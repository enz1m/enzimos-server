FROM archlinux:base

RUN pacman -Syu --noconfirm --needed \
        base-devel git go rustup cmake pkgconf wpewebkit cage sqlite dbus \
        namcap nodejs npm smartmontools qrencode \
    && pacman -Scc --noconfirm

RUN useradd -m -u 1000 builder \
    && echo "builder ALL=(ALL) NOPASSWD: /usr/bin/pacman" > /etc/sudoers.d/builder

USER builder

RUN rustup toolchain install 1.99.1 --profile minimal -c clippy,rustfmt \
    && rustup default 1.99.1
