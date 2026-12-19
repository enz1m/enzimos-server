# Security policy

## Reporting a vulnerability

Report vulnerabilities privately, either through GitHub's **Report a
vulnerability** button on this repository's Security tab or by email to
hello@enzim.dev. Don't open a public issue. Include the version, what an
attacker needs (network position, an account, a paired desktop) and the steps
to reproduce.

We acknowledge a report within a week and agree on a disclosure date with you
once a fix is available.

## Supported versions

enzimOS Server is in alpha. Only the latest release receives fixes.

## Scope

Security boundaries we treat as vulnerabilities when crossed:

- Anyone on the network without an account, or a signed-in user without the
  administrator role, reaching administrator operations.
- A paired desktop reading another desktop's backups or using a feature it
  wasn't granted.
- The API (which runs unprivileged) or an app container gaining unauthorized root on the
  server, or getting past the policy checks in `dev.enzim.ServerSystem1`.
- An app template getting past the catalogue policy: a privileged container,
  host paths it didn't declare, or an image that isn't pinned by digest.
- The server's certificate authority being able to vouch for names outside
  the server's own local names and private addresses.
- Any operation writing to a disk the administrator didn't choose, or to
  imported storage before it is adopted.

Apps from the catalogue are third-party software. Report their own
vulnerabilities upstream, and tell us if a template exposes them more than it
should.

## Optional full access

Anyone at the server keyboard can press Alt+F2 to enroll or replace the
server's root authenticator. Physical access is trusted. Protect the console
and any remote management interface that provides a virtual keyboard or
screen. A root shell can also use `enzimos-server full-access enable`,
`rotate` or `disable`. The dashboard cannot enroll this authenticator.

Full access is off by default. When enabled, a dashboard administrator who
also holds the server authenticator can deliberately run a script or open
a terminal as host root. This is an explicit exception to the usual limits
on administrator operations. The web service remains unprivileged. Neither
ordinary login codes nor recovery codes authorize full access.

A root code does not authenticate the text displayed by a compromised
dashboard. During approval a compromised dashboard can capture the code
or substitute another action. It can also control an open root terminal.
Armed schedules outlive sign-out and dashboard account changes. Disable
full access or rotate the server authenticator to revoke those approvals.
Root commands can change any file, bypass resource limits, persist outside
their unit and alter local logs. Revocation cannot undo those changes.

## Update authority

A dashboard administrator may choose a mirror for the locally pinned
channel. ServerSystem1 rejects signing material in requests and stored
operation plans, including previously queued plans. A mirror cannot change
the verification key.

Only a trusted root operator can provision a signing authority. In a root
shell on the server, run
`enzimos-server update-source CHANNEL_URL PUBLIC_KEY_FILE EXPECTED_FINGERPRINT`.
Check that fingerprint independently. This grants package installation
authority over the entire server. Physical enrollment of the automation
authenticator does not change update keys.

## Custom applications

Only an administrator can request a custom application review. The dashboard
converts supported README commands and Compose fields to a closed model.
ServerSystem1 validates that model, resolves public images and generates the
launch document. A digest pins content. It does not authenticate the author.
Each review belongs to one session for ten minutes and covers the previous
revision, requested permissions, resource identities, selected image
digests, recipients and secret versions. An edit, image update, return to a
previous definition or manual restart after stopping requires review again.

Standard services run as assigned non-root users. They get a read-only
image, bounded temporary storage, a quota on managed data, no capabilities
and only the chosen managed mounts. A share grant can expose its entire
contents, subject to file permissions. Published ports are reachable wherever
their bind address routes. A macvlan address exposes every listener on that
address to the LAN. The default firewall is off. Project networks do not
block outbound access to other hosts.

A privileged service, root user, host namespace, device or host path
including the Docker socket makes the entire project full access. A root
authenticator code approves that exact revision for supervised starts.
Disabling full access or rotating the authenticator invalidates grants
under the same lock used at launch and requests removal of managed root
containers. An unavailable engine can delay cleanup. Check pending cleanup
locally. An authorized root workload can establish independent persistence,
modify files and escape limits. Revocation cannot undo those effects.

Secret values are kept in private server state outside settings exports.
Docker and recipient services can read them. Keep credentials out of
commands, image names, ordinary environment fields and logs. A prior
definition can retain its previous secrets until superseded or removed.
See [custom app operations](docs/custom-apps.md) for recovery boundaries.

## Smart SMB write acknowledgements

Stock Samba authenticates the session. The Smart VFS filter sends the
session SID, Unix UID, tree session identifier and folder to the local
broker. The broker checks the worker process and live grant, reserves
space and holds admission through the filesystem sync and mirror checks.
Revocation serializes with this release of the VFS operation. It cannot
recall a result already released to Samba.

Samba schedules the SMB reply after the callback returns. A crash or
disconnect can lose a reply for an edit that is already durable. A queued
success can reach the client after a fence or revocation. A failed or
missing reply therefore leaves the outcome uncertain. Reopen with the
same authorized identity and inspect the file before retrying an append,
rename or other non-idempotent edit. No exactly-once replay, atomic
compound request or original-handle continuity across restart is promised.
Durable handles are requested when eligible. Samba still enforces access
on reconnect. Physical loss of volatile drive caches requires separate
qualification.

A loss closes admission before isolation. The service tracks each folder
mount separately from its readiness unit and pins the Samba process for
each permit until the filesystem call finishes. If withdrawal fails, it
can terminate that worker. If it cannot prove the worker stopped or the
share closed, it stops Samba as a last resort. This can briefly interrupt
Classic clients. A detached path alone never proves that writes stopped.
