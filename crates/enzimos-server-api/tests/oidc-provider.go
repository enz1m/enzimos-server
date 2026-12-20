// Test issuer for the ignored oidc_guest integration test. In an isolated guest,
// resolve id.example.test to loopback, trust a test CA, and place a leaf for
// that host and its key in cert.pem and key.pem. Run this fixture before the
// test. It signs arbitrary test identities and exits on /stop. Never deploy it.
package main

import (
	"crypto"
	"crypto/rand"
	"crypto/rsa"
	"crypto/sha256"
	"encoding/base64"
	"encoding/json"
	"net/http"
	"net/url"
	"os"
	"sync"
	"time"
)

const issuer = "https://id.example.test:9444"

var b64 = base64.RawURLEncoding.EncodeToString

func enc(v any) string { b, _ := json.Marshal(v); return b64(b) }
func main() {
	key, err := rsa.GenerateKey(rand.Reader, 2048)
	if err != nil {
		panic(err)
	}
	var codes sync.Map
	http.HandleFunc("/.well-known/openid-configuration", func(w http.ResponseWriter, r *http.Request) {
		json.NewEncoder(w).Encode(map[string]any{"issuer": issuer, "authorization_endpoint": issuer + "/authorize", "token_endpoint": issuer + "/token", "jwks_uri": issuer + "/jwks", "token_endpoint_auth_methods_supported": []string{"client_secret_basic"}, "id_token_signing_alg_values_supported": []string{"RS256"}})
	})
	http.HandleFunc("/jwks", func(w http.ResponseWriter, r *http.Request) {
		json.NewEncoder(w).Encode(map[string]any{"keys": []any{map[string]string{"kid": "k1", "alg": "RS256", "kty": "RSA", "use": "sig", "n": b64(key.N.Bytes()), "e": "AQAB"}}})
	})
	http.HandleFunc("/authorize", func(w http.ResponseWriter, r *http.Request) {
		q := r.URL.Query()
		if q.Get("client_id") != "dashboard" || q.Get("code_challenge_method") != "S256" || q.Get("nonce") == "" || q.Get("redirect_uri") != "https://tower.local/api/v1/auth/oidc/callback" {
			http.Error(w, "invalid", 400)
			return
		}
		id := make([]byte, 24)
		rand.Read(id)
		code := b64(id)
		codes.Store(code, q)
		http.Redirect(w, r, q.Get("redirect_uri")+"?code="+code+"&state="+q.Get("state"), 302)
	})
	http.HandleFunc("/token", func(w http.ResponseWriter, r *http.Request) {
		name, secret, ok := r.BasicAuth()
		q, found := codes.LoadAndDelete(r.FormValue("code"))
		if !ok || name != "dashboard" || secret != "guest-only" || !found {
			http.Error(w, "invalid", 403)
			return
		}
		p := q.(url.Values)
		sum := sha256.Sum256([]byte(r.FormValue("code_verifier")))
		if b64(sum[:]) != p.Get("code_challenge") || p.Get("redirect_uri") != r.FormValue("redirect_uri") || r.FormValue("grant_type") != "authorization_code" {
			http.Error(w, "pkce", 403)
			return
		}
		now := time.Now().Unix()
		c := map[string]any{"iss": issuer, "aud": "dashboard", "nonce": p.Get("nonce"), "sub": "user-a", "preferred_username": "anna", "iat": now, "exp": now + 300, "groups": []string{"ops"}}
		switch p.Get("test") {
		case "nonce":
			c["nonce"] = "wrong"
		case "aud":
			c["aud"] = "bad"
		case "iss":
			c["iss"] = "bad"
		case "expiry":
			c["exp"] = now - 10
		case "member":
			c["groups"] = []string{"team"}
		case "unknown":
			c["sub"] = "unbound"
		case "unmapped":
			c["groups"] = []string{"other"}
		}
		input := enc(map[string]string{"kid": "k1", "alg": "RS256"}) + "." + enc(c)
		d := sha256.Sum256([]byte(input))
		sig, _ := rsa.SignPKCS1v15(rand.Reader, key, crypto.SHA256, d[:])
		if p.Get("test") == "signature" {
			sig[0] ^= 1
		}
		json.NewEncoder(w).Encode(map[string]any{"id_token": input + "." + b64(sig), "token_type": "Bearer", "access_token": "unused"})
	})
	http.HandleFunc("/stop", func(w http.ResponseWriter, r *http.Request) { os.Exit(0) })
	panic(http.ListenAndServeTLS("127.0.0.1:9444", "cert.pem", "key.pem", nil))
}
