import hashlib, json, os, pathlib, secrets, subprocess as sp, sys, time

bus = "dev.enzim.ServerSystem1"


def call(method, *args):
    out = sp.check_output(
        ["busctl", "--json=short", "--timeout=90", "call", bus, "/dev/enzim/ServerSystem1", bus, method, "s" * len(args), *args],
        text=True,
    )
    return json.loads(json.loads(out)["data"][0])


def query(kind, **p):
    return call("Query", kind, json.dumps(p))


def op(kind, **params):
    print("PLAN", kind, params)
    rid = secrets.token_hex(16)
    plan = call("Plan", rid, kind, json.dumps(params), "owner")
    print("SUBMIT", plan["planSha256"])
    job = call("Submit", rid, plan["planSha256"])
    while job["state"] in ("running", "queued"):
        time.sleep(0.2)
        job = call("Status", rid)
    print("END", job["state"], job["result"], job.get("error"))
    assert job["state"] == "completed", job
    return job["result"]


p, f, accounts, uids, prior, digest, ino = json.loads(pathlib.Path("reopen-private").read_text())


def refresh():
    sp.run(["busctl", "--timeout=90", "call", bus, "/dev/enzim/ServerSystem1", bus, "RefreshSmartShares", "s", json.dumps(uids)], check=True)


def smb(name, cmd, deny=False):
    r = sp.run(
        ["smbclient", "//127.0.0.1/docs", "-U", name, "-m", "SMB3", "-c", cmd],
        capture_output=True,
        env=dict(os.environ, PASSWD=accounts[name]),
        timeout=120,
    )
    print(name, cmd, r.returncode, (r.stdout + r.stderr).decode(errors="replace")[-240:])
    if deny:
        assert b"NT_STATUS_ACCESS_DENIED" in r.stdout + r.stderr or b"NT_STATUS_MEDIA_WRITE_PROTECTED" in r.stdout + r.stderr
    else:
        assert r.returncode == 0 and b"NT_STATUS_" not in r.stdout + r.stderr


def folder_info():
    status = query("smart-pool-status")
    pool = next(x for x in status["pools"] if x["pool"] == p)
    return next(x for x in pool["inventory"]["folders"] if x["id"] == f)


mode = sys.argv[1]
refresh()

if mode == "clean":
    info = folder_info()
    print("CLEAN INVENTORY", info.get("editors"), info.get("editingHold"))
    assert sorted(info.get("editors") or []) == ["alice", "ben"], info
    assert info.get("editingHold") is None, info
    begun = time.monotonic()
    while True:
        try:
            smb("ben", "get witness witness-after-clean")
            break
        except AssertionError:
            if time.monotonic() - begun > 60:
                raise
            time.sleep(0.5)
    print("SHARE BACK AFTER %.1f s" % (time.monotonic() - begun))
    assert hashlib.sha256(pathlib.Path("witness-after-clean").read_bytes()).hexdigest() == digest
    data = b"clean-restart-auto-resume-" + secrets.token_bytes(4096)
    pathlib.Path("clean-payload").write_bytes(data)
    want = hashlib.sha256(data).hexdigest()
    pathlib.Path("clean-digest").write_text(want)
    os.sync()
    smb("ben", "put clean-payload clean-resume")
    smb("alice", "get clean-resume clean-check")
    assert hashlib.sha256(pathlib.Path("clean-check").read_bytes()).hexdigest() == want
    print("PASS clean restart resumed editing automatically")
elif mode == "crash":
    info = folder_info()
    print("CRASH INVENTORY", info.get("editors"), info.get("editingHold"))
    assert sorted(info.get("editors") or []) == ["alice", "ben"], info
    assert info.get("editingHold") is None, info
    want = pathlib.Path("clean-digest").read_text().strip()
    smb("ben", "get clean-resume crash-readback")
    assert hashlib.sha256(pathlib.Path("crash-readback").read_bytes()).hexdigest() == want
    smb("ben", "put clean-payload after-crash")
    smb("alice", "get after-crash crash-check")
    assert hashlib.sha256(pathlib.Path("crash-check").read_bytes()).hexdigest() == want
    print("PASS open-epoch crash verified the disks and resumed editing")
else:
    raise SystemExit(f"unknown mode: {mode}")
