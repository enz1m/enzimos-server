// The embedded network has no host interface. Only the API's committed
// app ports forward to loopback, and they disappear with the parent pipe.
package main

import (
	"context"
	"encoding/json"
	"io"
	"net"
	"os"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/netbirdio/netbird/client/embed"
	"github.com/netbirdio/netbird/client/internal/auth"
	"github.com/netbirdio/netbird/client/internal/peer"
	"github.com/netbirdio/netbird/client/internal/profilemanager"
	"google.golang.org/grpc/codes"
	"google.golang.org/grpc/status"
)

type login struct {
	Control string
	Key     string
	Resume  bool
}
type device struct {
	Name   string `json:"name"`
	Online bool   `json:"online"`
}
type snapshot struct {
	Status string   `json:"status"`
	Reason string   `json:"reason,omitempty"`
	Login  string   `json:"login,omitempty"`
	Code   string   `json:"code,omitempty"`
	IP     string   `json:"ip,omitempty"`
	Count  int      `json:"peerCount"`
	Peers  []device `json:"peers"`
}

func connect(req login, updates chan<- snapshot, ready chan<- *embed.Client) string {
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Minute)
	defer cancel()
	// A new enrollment may belong to a different account at the same origin.
	if !req.Resume {
		if err := os.Remove("profile.json"); err != nil && !os.IsNotExist(err) {
			return "client"
		}
	}
	cfg, err := profilemanager.UpdateOrCreateConfig(profilemanager.ConfigInput{ConfigPath: "profile.json", ManagementURL: req.Control})
	if err != nil {
		return "client"
	}
	opts := embed.Options{DeviceName: "enzimos-apps", ManagementURL: req.Control, ConfigPath: "profile.json", DisableClientRoutes: true, BlockLANAccess: true, LogOutput: io.Discard}
	switch {
	case req.Resume:
		opts.PrivateKey = cfg.PrivateKey
	case req.Key != "":
		opts.SetupKey = req.Key
	default:
		flow, err := auth.NewOAuthFlow(ctx, cfg, false, true, "", false)
		if err != nil {
			return "management"
		}
		info, err := flow.RequestAuthInfo(ctx)
		if err != nil {
			return "management"
		}
		link := info.VerificationURIComplete
		if link == "" {
			link = info.VerificationURI
		}
		updates <- snapshot{Status: "NeedsLogin", Login: link, Code: info.UserCode}
		token, err := flow.WaitToken(ctx, info)
		if err != nil {
			return "login"
		}
		opts.JWTToken = token.GetTokenToUse()
	}
	node, err := embed.New(opts)
	if err != nil {
		return "client"
	}
	if err = node.Start(ctx); err != nil {
		switch status.Code(err) {
		case codes.PermissionDenied, codes.InvalidArgument, codes.Unauthenticated, codes.NotFound:
			if req.Key != "" {
				return "key"
			}
			return "login"
		}
		return "management"
	}
	ready <- node
	return ""
}

type binding struct {
	net.Listener
	mu        sync.Mutex
	active    map[net.Conn]net.Conn
	withdrawn time.Time
}

func bind(node *embed.Client, port uint16) (*binding, error) {
	addr := ":" + strconv.Itoa(int(port))
	l, err := node.ListenTCP(addr)
	if err != nil {
		return nil, err
	}
	b := &binding{Listener: l}
	go b.forward("127.0.0.1" + addr)
	return b, nil
}

func (l *binding) enable() {
	l.mu.Lock()
	defer l.mu.Unlock()
	if l.active == nil {
		l.active = make(map[net.Conn]net.Conn)
	}
}

func (l *binding) revoke() {
	l.mu.Lock()
	active := l.active
	l.active = nil
	l.mu.Unlock()
	if active == nil {
		return
	}
	l.withdrawn = time.Now()
	for remote, local := range active {
		remote.Close()
		if local != nil {
			local.Close()
		}
	}
}

func (l *binding) forward(target string) {
	for {
		conn, err := l.Accept()
		if err != nil {
			return
		}
		l.mu.Lock()
		if l.active == nil {
			l.mu.Unlock()
			conn.Close()
			continue
		}
		l.active[conn] = nil
		l.mu.Unlock()
		go l.proxy(conn, target)
	}
}

func (l *binding) proxy(conn net.Conn, target string) {
	defer conn.Close()
	defer func() { l.mu.Lock(); delete(l.active, conn); l.mu.Unlock() }()
	local, err := net.DialTimeout("tcp", target, 5*time.Second)
	if err != nil {
		return
	}
	defer local.Close()
	// A revoke and re-share can both finish while the loopback dial is pending.
	l.mu.Lock()
	_, allowed := l.active[conn]
	if allowed {
		l.active[conn] = local
	}
	l.mu.Unlock()
	if !allowed {
		return
	}
	go func() { io.Copy(local, conn); local.Close() }()
	io.Copy(conn, local)
}

func nodeStatus(node *embed.Client) snapshot {
	s, err := node.Status()
	if err != nil || !s.ManagementState.Connected {
		return snapshot{Status: "Disconnected"}
	}
	out := snapshot{Status: "Running", IP: strings.Split(s.LocalPeerState.IP, "/")[0], Count: len(s.Peers)}
	for _, online := range []bool{true, false} {
		for _, p := range s.Peers {
			if len(out.Peers) == 12 {
				break
			}
			if (p.ConnStatus == peer.StatusConnected) == online {
				name := strings.TrimSuffix(p.FQDN, ".")
				if name == "" {
					name = p.IP
				}
				out.Peers = append(out.Peers, device{name, online})
			}
		}
	}
	return out
}

func main() {
	in, out := json.NewDecoder(os.Stdin), json.NewEncoder(os.Stdout)
	var req login
	if in.Decode(&req) != nil {
		return
	}
	updates := make(chan snapshot)
	ready := make(chan *embed.Client)
	go func(req login) {
		if reason := connect(req, updates, ready); reason != "" {
			updates <- snapshot{Status: "Failed", Reason: reason}
		}
	}(req)
	req = login{}
	current := snapshot{Status: "Connecting"}
	var node *embed.Client
	listeners := map[uint16]*binding{}
	for {
		var request struct {
			Ports []uint16
			Stage uint16
		}
		if in.Decode(&request) != nil {
			return
		}
		select {
		case current = <-updates:
		case node = <-ready:
		default:
		}
		if node != nil {
			current = nodeStatus(node)
		}
		if request.Stage != 0 {
			if current.Status != "Running" {
				if out.Encode(current) != nil {
					return
				}
				continue
			}
			if request.Stage < 1024 {
				return
			}
			l := listeners[request.Stage]
			if l == nil {
				var err error
				l, err = bind(node, request.Stage)
				if err != nil {
					if out.Encode(snapshot{Status: "Unavailable"}) != nil {
						return
					}
					continue
				}
			}
			// Bind before the policy write, but never forward until it commits.
			var commit bool
			if out.Encode(current) != nil || in.Decode(&commit) != nil {
				return
			}
			if commit {
				listeners[request.Stage] = l
				l.enable()
			} else if listeners[request.Stage] == nil {
				l.Close()
			}
			if out.Encode(commit) != nil {
				return
			}
			continue
		}
		ports := request.Ports
		if current.Status != "Running" {
			ports = nil
		}
		next := map[uint16]*binding{}
		for _, port := range ports {
			if port < 1024 {
				return
			}
			l := listeners[port]
			if l == nil {
				var err error
				l, err = bind(node, port)
				if err != nil {
					return
				}
			}
			l.enable()
			next[port] = l
		}
		for port, l := range listeners {
			if next[port] != nil {
				continue
			}
			// Netstack cannot rebind while accepted connections remain in TIME_WAIT.
			// Reject new connections immediately and retire the socket after that interval.
			l.revoke()
			if time.Since(l.withdrawn) > 90*time.Second {
				l.Close()
			} else {
				next[port] = l
			}
		}
		listeners = next
		if out.Encode(current) != nil {
			return
		}
	}
}
