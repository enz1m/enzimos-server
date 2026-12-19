#!/usr/bin/env python3
"""Read-only OCI digest resolver and catalogue update checker.

Usage:
  check-updates.py [--resolve-b17] [CATALOGUE_DIR]
"""
import json
import pathlib
import re
import sys
import urllib.error
import urllib.parse
import urllib.request

ACCEPT = ", ".join([
    "application/vnd.oci.image.index.v1+json",
    "application/vnd.docker.distribution.manifest.list.v2+json",
    "application/vnd.oci.image.manifest.v1+json",
    "application/vnd.docker.distribution.manifest.v2+json",
])

B17_TARGETS = [
    ("plex", "docker.io/plexinc/pms-docker", "latest"),
    ("pihole", "docker.io/pihole/pihole", "latest"),
    ("adguard-home", "docker.io/adguard/adguardhome", "latest"),
    ("nextcloud", "docker.io/library/nextcloud", "30-apache"),
    ("nextcloud-pg", "docker.io/library/postgres", "16-alpine"),
    ("nextcloud-valkey", "docker.io/valkey/valkey", "8-alpine"),
    ("qbittorrent", "lscr.io/linuxserver/qbittorrent", "latest"),
    ("sonarr", "lscr.io/linuxserver/sonarr", "latest"),
    ("radarr", "lscr.io/linuxserver/radarr", "latest"),
    ("prowlarr", "lscr.io/linuxserver/prowlarr", "latest"),
    ("bazarr", "lscr.io/linuxserver/bazarr", "latest"),
    ("jellyseerr", "docker.io/fallenbagel/jellyseerr", "latest"),
    ("frigate", "ghcr.io/blakeblackshear/frigate", "stable"),
    ("grafana", "docker.io/grafana/grafana-oss", "latest"),
    ("prometheus", "docker.io/prom/prometheus", "latest"),
    ("gitea", "docker.io/gitea/gitea", "1.22-rootless"),
    ("mealie", "ghcr.io/mealie-recipes/mealie", "latest"),
    ("actual-budget", "docker.io/actualbudget/actual-server", "latest"),
    ("stirling-pdf", "docker.io/stirlingtools/stirling-pdf", "latest"),
    ("ntfy", "docker.io/binwiederhier/ntfy", "latest"),
    ("linkding", "docker.io/sissbruecker/linkding", "latest"),
    ("homepage", "ghcr.io/gethomepage/homepage", "latest"),
]


def resolve_digest(ref: str, tag: str) -> str:
    reg, repo = ref.split("/", 1)
    host = "registry-1.docker.io" if reg == "docker.io" else reg
    url = f"https://{host}/v2/{repo}/manifests/{tag}"
    req = urllib.request.Request(url, method="HEAD", headers={"Accept": ACCEPT})
    try:
        with urllib.request.urlopen(req, timeout=20) as resp:
            digest = resp.headers.get("Docker-Content-Digest")
            if not digest:
                raise RuntimeError("missing Docker-Content-Digest")
            return digest
    except urllib.error.HTTPError as err:
        if err.code != 401:
            raise
        hdr = err.headers.get("WWW-Authenticate", "")
        params = {}
        for part in hdr.split(" ", 1)[1].split(","):
            k, v = part.strip().split("=", 1)
            params[k] = v.strip('"')
        realm = params["realm"]
        q = urllib.parse.urlencode({k: v for k, v in params.items() if k != "realm"})
        with urllib.request.urlopen(f"{realm}?{q}", timeout=20) as tresp:
            tok = json.loads(tresp.read())["token"]
        req2 = urllib.request.Request(
            url, method="HEAD", headers={"Accept": ACCEPT, "Authorization": f"Bearer {tok}"}
        )
        with urllib.request.urlopen(req2, timeout=20) as resp2:
            digest = resp2.headers.get("Docker-Content-Digest")
            if not digest:
                raise RuntimeError("missing Docker-Content-Digest")
            return digest


def check_catalogue(root: pathlib.Path) -> int:
    rc = 0
    pat = re.compile(r'image\s*=\s*"([^"]+?):([^":@]+)@(sha256:[0-9a-f]{64})"')
    for app_toml in sorted(root.glob("*/app.toml")):
        app_id = app_toml.parent.name
        text = app_toml.read_text()
        for m in pat.finditer(text):
            ref, tag, pinned = m.group(1), m.group(2), m.group(3)
            try:
                latest = resolve_digest(ref, tag)
                state = "current" if latest == pinned else f"update-available ({latest[:19]}...)"
                print(f"{app_id:18s} {ref}:{tag}  {state}")
            except Exception as ex:
                print(f"{app_id:18s} {ref}:{tag}  ERROR: {ex}", file=sys.stderr)
                rc = 1
    return rc


def main() -> int:
    if "--resolve-b17" in sys.argv:
        rc = 0
        for key, ref, tag in B17_TARGETS:
            try:
                d = resolve_digest(ref, tag)
                print(f"{key:18s} {ref}:{tag}@{d}")
            except Exception as ex:
                print(f"{key:18s} ERROR {ref}:{tag}: {ex}", file=sys.stderr)
                rc = 1
        return rc
    root = pathlib.Path(sys.argv[1]) if len(sys.argv) > 1 else pathlib.Path("catalogue")
    return check_catalogue(root)


if __name__ == "__main__":
    raise SystemExit(main())
