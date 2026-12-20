package main

import (
	"io"
	"net"
	"testing"
	"time"
)

func TestWithdrawAndReshare(t *testing.T) {
	listen := func() net.Listener {
		l, err := net.Listen("tcp", "127.0.0.1:0")
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { l.Close() })
		return l
	}
	app := listen()
	go func() {
		for {
			c, err := app.Accept()
			if err != nil {
				return
			}
			io.WriteString(c, "shared")
			c.Close()
		}
	}()
	b := &binding{Listener: listen()}
	go b.forward(app.Addr().String())
	for _, enabled := range []bool{false, true, false, true} {
		if enabled {
			b.enable()
		} else {
			b.revoke()
		}
		c, err := net.DialTimeout("tcp", b.Addr().String(), time.Second)
		if err != nil {
			t.Fatal(err)
		}
		c.SetDeadline(time.Now().Add(time.Second))
		body, err := io.ReadAll(c)
		c.Close()
		if err != nil || enabled != (string(body) == "shared") {
			t.Fatalf("enabled=%t, response=%q, error=%v", enabled, body, err)
		}
	}
}

func TestRevokeClosesBothEndsOfLiveSession(t *testing.T) {
	app, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer app.Close()
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer listener.Close()
	b := &binding{Listener: listener}
	b.enable()
	go b.forward(app.Addr().String())
	peer, err := net.DialTimeout("tcp", listener.Addr().String(), time.Second)
	if err != nil {
		t.Fatal(err)
	}
	defer peer.Close()
	listenerDeadline := time.Now().Add(3 * time.Second)
	app.(*net.TCPListener).SetDeadline(listenerDeadline)
	local, err := app.Accept()
	if err != nil {
		t.Fatal(err)
	}
	defer local.Close()
	local.SetDeadline(listenerDeadline)
	peer.SetDeadline(listenerDeadline)
	if _, err := peer.Write([]byte("x")); err != nil {
		t.Fatal(err)
	}
	var data [1]byte
	if _, err := io.ReadFull(local, data[:]); err != nil || data[0] != 'x' {
		t.Fatalf("session not established: %v", err)
	}
	b.revoke()
	b.enable()
	for _, c := range []net.Conn{peer, local} {
		if _, err := c.Read(data[:]); err != io.EOF {
			t.Fatalf("expected revoked session to close: %v", err)
		}
	}
}
