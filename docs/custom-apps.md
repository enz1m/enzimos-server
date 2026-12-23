# Custom apps

In Apps, choose Add custom app. Paste the text from the app's README or
fill in the form by hand. Use a public Linux amd64 image. For example,
try this temporary HTTP service.

```sh
docker run -d -p 8080:8080 busybox:1.37 httpd -f -p 8080 -h /tmp
```

The example serves an empty directory on TCP 8080. It has no persistent
files. A missing index can produce an HTTP error. Remove the mapping if
you do not want that port reachable. Use a managed folder at /www and
change the last argument to /www for a persistent document root.

## What to check

- Use an explicit list of command arguments. The importer never executes
  pasted shell syntax. It rejects unsupported Compose fields, build steps,
  aliases, duplicate keys and inherited environment files.
- Choose a btrfs or ZFS pool and set a data limit. Every service gets its
  own assigned user unless you explicitly request root. Map every image
  volume. A managed folder belongs to a single service. An image that
  must start as root may fail without that request.
- A service that runs as root may also change owners and switch users in
  its container (CHOWN, DAC_OVERRIDE, FOWNER, SETGID and SETUID). It can
  change every file in its folders, whoever owns it. An app reviewed before
  this was added gets it with its next review.
- An app can write inside its own container. Its user owns the folders
  there. The image's files and the top folder still belong to root, so the
  app can replace a file but not edit it in place, and can't add a folder
  directly under /. These files are lost on every update and
  whenever the app stops or its settings change. Use a quota-backed data
  folder for anything worth keeping.
- Keep the app's system files read-only is in the review. With it on, the
  app can only write to its folders and to temporary space at /tmp, which
  counts towards the memory budget. Apps installed before this setting
  existed have it on.
- Container files and Docker images are on the pool of the first installed
  app, never on the system disk. The data limit excludes them, historical
  snapshots and shared folders. Leave room on the pool for them.
- An app that writes more than 10 GiB inside its container is stopped and
  stays stopped. On a pool that is 95% full, so is an app that holds more
  there than what is left on the pool. Its folders are kept. The size is
  checked every few minutes, and only after something was written.
- Keep passwords secret with the lock beside a setting. Verify every
  recipient and publisher.
  Approval pins the selected image, including its defaults. The service can
  send data to its peers, the host, LAN and internet as routing permits.
- Docker Hub, ghcr.io and lscr.io are the default registries. Other public
  registries require separate confirmation. Private login, arbitrary token
  services and redirects to unrelated hosts on registry API or token requests
  are unsupported. For the default registries, content-addressed blob downloads
  may follow credential-free public HTTPS redirects to a public CDN host, and
  every downloaded blob is verified against its pinned SHA-256 digest.
- To use macvlan, configure and confirm the managed LAN bridge, reserve an
  IPv4 address outside DHCP and choose a single frontend. Remove host port
  mappings. Every listener on the LAN address may be reachable. Switches
  must allow multiple MAC addresses. A duplicate-address probe cannot find
  offline devices. The host cannot directly contact that address via its
  parent. No host shim is installed. Remove the app to release the address.
- Full access requires local enrollment and a fresh root authenticator code.
  Treat a root application as an administrator of the entire server.

## Updates and recovery

Review update resolves the current tag again. Compare the old and new
digests and permissions. Starting a replacement stops the old project and
takes a snapshot of its app dataset. A failed replacement can leave the
project stopped. Review previous definition restores the last retained
configuration, pinned images and secret versions within the same trust
tier. It uses the current data. Confirm that the earlier software can read
the data before approving. No database downgrade or snapshot restore is
automatic.

An app snapshot covers only managed app data. Shared folders follow their
own backup policies. External host writes, Docker state, secrets and app
grants are outside that snapshot. Neither system rollback nor settings
export backs up the app dataset. Maintain an independent backup and test
recovery before using a new image. Removal keeps app data unless you
separately request deletion. Snapshots can prevent ZFS dataset deletion.
