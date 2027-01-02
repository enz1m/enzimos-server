#!/usr/bin/env python3
"""Run with the English content/docs/server directory from the website checkout."""

import json
import re
import sys
from pathlib import Path


def plain(line):
    line = re.sub(r"!\[.*?\]\(.*?\)|</?kbd>", "", line)
    line = re.sub(r"\[(.*?)\]\(.*?\)", r"\1", line)
    line = line.replace("**", "").replace("`", "").removeprefix("> ").strip()
    if line.startswith("|"):
        if re.fullmatch(r"[ |:-]+", line):
            return ""
        line = " — ".join(cell.strip() for cell in line.strip("|").split("|"))
    return line


def shown(block):
    """The words of `plain` with their lines, lists and bold names, for reading."""
    lines, row = [], 0
    for line in block.splitlines():
        line = re.sub(r"!\[.*?\]\(.*?\)|</?kbd>", "", line)
        line = re.sub(r"\[(.*?)\]\(.*?\)", r"\1", line).removeprefix("> ").strip()
        row = row + 1 if line.startswith("|") else 0
        if row in (1, 2):
            continue
        if row:
            line = "- " + " — ".join(cell.strip() for cell in line.strip("|").split("|"))
        lines.append(line)
    return re.sub(r"\n{3,}", "\n\n", "\n".join(lines)).strip()


def sections(page):
    _, meta, body = page.read_text().split("---", 2)
    title = re.search(r"^title: (.+)$", meta, re.M)[1]
    heading = ""
    for block in re.split(r"(?m)^(?=#{2,} )", body):
        lines = block.strip().splitlines()
        if lines and lines[0].startswith("#"):
            heading = lines.pop(0).lstrip("# ")
        pages = PAGES.pop((title, heading), "").split()
        if (title, heading) == ("Apps", ""):
            heading = "Choose a pool to save app data"
            lines += [
                "",
                "1. Open **Store**, choose an app and select **Install**.",
                "2. Use the **Pool for its data** selector to choose where the new app saves its files. If only one pool is available, it is usually selected automatically.",
            ]
        elif (title, heading) == ("Apps", "Install an app"):
            lines = [line.replace("Choose the pool for its data", "Choose **Install**, then **Pool for its data**") for line in lines]
        text = " ".join(filter(None, map(plain, lines)))
        if text:
            labels = re.findall(r"\*\*([^*]+)\*\*", "\n".join(lines))
            menus = [label for label in labels if label in MENUS]
            if "In File Explorer," in text:
                menus.insert(0, "File Explorer")
            yield dict(article=title, heading=heading, menu=menus[:1], pages=pages, text=text, shown=shown("\n".join(lines)))


MENUS = {
    "Users", "Files", "Backups", "Apps", "Store", "Pools", "Shares",
    "Settings › System & Updates", "Settings › Backup & Reset",
    "Go › Connect to Server", "Change pool › Add disk",
}

# The dashboard pages a section is about, the most useful first. The names are those of `AssistantPage`.
PAGES = {
    ("Apps", ""): "appStore pools",
    ("Apps", "Install an app"): "appStore",
    ("Apps", "Where to find an app password"): "apps",
    ("Apps", "Update an app"): "apps",
    ("Apps", "If an app is waiting"): "apps",
    ("Apps", "Add your own app"): "apps",
    ("Back up and restore", "Set up a backup"): "backups",
    ("Back up and restore", "Restore a file or folder from a backup"): "backups",
    ("Back up and restore", "Bring everything back"): "backups pools",
    ("Back up and restore", "Settings backup"): "settingsBackup",
    ("When a disk fails", ""): "pools",
    ("When a disk fails", "Replace a disk in a Smart Pool"): "pools",
    ("When a disk fails", "Classic pools"): "pools",
    ("Install the server", "Forgot your password?"): "users",
    ("Local AI", ""): "localAi",
    ("Local AI", "Get a model"): "localAi",
    ("Local AI", "Use it"): "localAi",
    ("Connect an enzimOS desktop", "Back up the computer"): "devices",
    ("Pools and folders", ""): "pools",
    ("Pools and folders", "Choose protection for a folder"): "pools",
    ("Pools and folders", "Add an SSD cache"): "pools",
    ("Pools and folders", "Add a disk"): "pools",
    ("Pools and folders", "Check your files"): "pools",
    ("Pools and folders", "Bring disks from another system"): "import pools",
    ("Sandboxes", "Make one"): "developer",
    ("Sandboxes", "Let an AI agent use them"): "settingsAgents",
    ("People and shared folders", "Add a user account"): "users",
    ("People and shared folders", "Set a share password"): "users",
    ("People and shared folders", "Share a folder"): "pools shares",
    ("People and shared folders", "Connect Windows to a shared folder"): "users",
    ("People and shared folders", "Connect a Mac to a shared folder"): "users",
    ("People and shared folders", "Open it on enzimOS or in a browser"): "files",
    ("People and shared folders", "Open shared folders on a phone"): "files",
    ("People and shared folders", "Restore a deleted file"): "filesDeleted filesSnapshots backups",
    ("People and shared folders", "Free up space after deleting files"): "filesDeleted",
    ("People and shared folders", "Go back to an earlier version"): "filesSnapshots backups",
    ("Updates and going back", "Update"): "settingsSystem",
    ("Updates and going back", "Go back"): "settingsSystem",
    ("Virtual machines", "Create one"): "vms",
    ("Virtual machines", "Try something risky"): "vms",
    ("Virtual machines", "Back it up"): "vms backups",
}


source = Path(sys.argv[1])
pages = sorted(source.glob("*.md"))
if not (source / "index.md").is_file():
    sys.exit("Expected the server documentation directory")
data = [item for page in pages for item in sections(page)]
steps = (
    "1. Open **Apps**, select the app, then choose **Logs**. Choose **Refresh** for the latest lines.\n"
    "2. Open **Network** and find the app under **App access**. Check its public HTTPS and Tailscale addresses. "
    "These control remote access. You don’t need to make an app public to use it at home."
)
data.append(dict(article="Apps", heading="App logs and network access", menu=["Apps"],
                 pages=["apps"], text=" ".join(map(plain, steps.splitlines())), shown=steps))
if PAGES:
    sys.exit(f"The guide no longer has these sections: {list(PAGES)}")
target = Path(__file__).resolve().parents[1] / "crates/enzimos-server-api/src/agents/help.json"
target.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n")
