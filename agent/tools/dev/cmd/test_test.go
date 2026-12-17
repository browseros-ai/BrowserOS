package cmd

import (
	"fmt"
	"net"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func TestResolveTestPorts(t *testing.T) {
	for _, host := range []string{"127.0.0.1", "0.0.0.0", "[::1]"} {
		t.Run(host, func(t *testing.T) { checkTestPorts(t, host) })
	}
}

func checkTestPorts(t *testing.T, host string) {
	listener, err := net.Listen("tcp", host+":0")
	if err != nil && host == "[::1]" {
		t.Skipf("IPv6 loopback unavailable: %v", err)
	}
	if err != nil {
		t.Fatal(err)
	}
	defer listener.Close()
	busy := listener.Addr().(*net.TCPAddr).Port

	for _, tc := range []struct {
		name string
		port int
		want string
	}{
		{"zero", 0, "out of range"},
		{"above range", 65536, "out of range"},
		{"duplicate", 9105, "duplicate"},
		{"occupied", busy, fmt.Sprintf("port %d is already in use", busy)},
	} {
		t.Run(tc.name, func(t *testing.T) {
			root := t.TempDir()
			env := fmt.Sprintf("BROWSEROS_CDP_PORT=%d\nBROWSEROS_SERVER_PORT=9105\nBROWSEROS_EXTENSION_PORT=9305\n", tc.port)
			if err := os.WriteFile(filepath.Join(root, ".env.development"), []byte(env), 0o600); err != nil {
				t.Fatal(err)
			}
			if _, err := resolveTestPorts(root); err == nil || !strings.Contains(err.Error(), tc.want) {
				t.Fatalf("expected %q, got %v", tc.want, err)
			}
		})
	}

	if host == "0.0.0.0" {
		host = "127.0.0.1"
	}
	conn, err := net.DialTimeout("tcp", fmt.Sprintf("%s:%d", host, busy), time.Second)
	if err != nil {
		t.Fatalf("original listener unavailable: %v", err)
	}
	conn.Close()
}
