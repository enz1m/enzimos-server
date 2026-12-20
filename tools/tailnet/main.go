// The generic userspace daemon forwards unclaimed ports to host loopback.
// tsnet rejects unmatched TCP and UDP flows after Serve checks its listeners.
package main

import (
	"context"
	"io"
	"net"
	"os"
	"path/filepath"

	"tailscale.com/tsnet"
)

func main() {
	if len(os.Args) != 2 {
		os.Exit(2)
	}
	dir := os.Args[1]
	quiet := func(string, ...any) {}
	node := &tsnet.Server{Dir: dir, Hostname: "enzimos-apps", UserLogf: quiet, Logf: quiet}
	defer node.Close()
	client, err := node.LocalClient()
	if err != nil || client.Dial == nil {
		os.Exit(1)
	}
	socket := filepath.Join(dir, "node.sock")
	if err := os.Remove(socket); err != nil && !os.IsNotExist(err) {
		os.Exit(1)
	}
	listener, err := net.Listen("unix", socket)
	if err != nil {
		os.Exit(1)
	}
	defer listener.Close()
	for {
		conn, err := listener.Accept()
		if err != nil {
			return
		}
		go func() {
			defer conn.Close()
			backend, err := client.Dial(context.Background(), "tcp", "local-tailscaled.sock:80")
			if err != nil {
				return
			}
			defer backend.Close()
			go func() { io.Copy(backend, conn); backend.Close() }()
			io.Copy(conn, backend)
		}()
	}
}
