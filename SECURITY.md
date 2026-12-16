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
- The API (which runs unprivileged) or an app container getting root on the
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
