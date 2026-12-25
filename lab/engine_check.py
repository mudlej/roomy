#!/usr/bin/env python3
"""roomy lab: drive the real `roomy` program against real QEMU and a real guest.
Runs inside the Arch lab box (distrobox.ini) only.

Builds roomy, creates a VM from the cached Arch cloud image, and walks it
through its lifecycle (start, shared folder, pause, suspend, continue,
restart, shut down, force off, plus a GPU-accelerated VM and a killed
supervisor). Everything observed is written to work/lab/results/engine-<time>/.
gui_check.py, gpu_check.py and probe.py import their shared helpers from here.

Usage: just lab-engine        (about 6 minutes)
Set ROOMY_LAB_KEEP=1 to keep the test VMs in work/lab/scratch/ afterwards.
"""
import contextlib
import json
import os
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
import traceback
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent
# Everything a run downloads or writes lives under the checkout's work/ folder, which git ignores.
DATA = REPO / "work" / "lab"
TS = time.strftime("%Y%m%d-%H%M%S")
OUT = WORK = None  # set by start_run()
BASE_IMAGE = Path(os.environ.get("ROOMY_LAB_IMAGE") or DATA / "cache" / "Arch-Linux-x86_64-cloudimg.qcow2")
# ROOMY_LAB_PROGRAM: another build of roomy, for dry runs of these scripts.
ROOMY = Path(os.environ.get("ROOMY_LAB_PROGRAM") or REPO / "target" / "release" / "roomy")
KEEP = os.environ.get("ROOMY_LAB_KEEP") == "1"

REPORT = {"started": TS, "steps": []}
BEFORE = set()    # processes that were already running when the run began
VMS = []          # folders of every VM created, for cleanup
_log_file = None


def log(msg):
    line = f"[{time.strftime('%H:%M:%S')}] {msg}"
    with contextlib.suppress(OSError):  # the terminal may be gone
        print(line, flush=True)
    if _log_file:
        _log_file.write(line + "\n")
        _log_file.flush()


def log_to(path):
    """From now on, also append every log line to `path`."""
    global _log_file
    _log_file = open(path, "a")


def link_latest(name, folder):
    """Point work/lab/results/<name> at `folder`, the newest run of its kind."""
    latest = folder.parent / name
    with contextlib.suppress(OSError):
        if latest.is_symlink():
            latest.unlink()
        latest.symlink_to(folder.name)


def start_run(kind):
    """Begin a run: results go to work/lab/results/<kind>-<time>, scratch files to work/lab/scratch/<kind>-<time>."""
    global OUT, WORK
    OUT = DATA / "results" / f"{kind}-{TS}"
    WORK = DATA / "scratch" / f"{kind}-{TS}"
    OUT.mkdir(parents=True)
    WORK.mkdir(parents=True)
    os.chmod(WORK, 0o700)
    # A closed terminal ends the run like Ctrl+C does. Otherwise its VMs would be left running.
    for ending in (signal.SIGHUP, signal.SIGTERM):
        signal.signal(ending, signal.default_int_handler)
    # Lab VMs must not show up in (or disturb) the library of the person running this.
    os.environ["XDG_CONFIG_HOME"] = str(WORK / "config")
    log_to(OUT / "run.log")
    link_latest(f"latest-{kind}", OUT)
    BEFORE.update(line.split()[0] for line in processes())
    log(f"results: {OUT}")


def step_note(s):
    return str(s.get("error") or s["data"].get("why") or "")[:150]


def finish_run(title, stop=None, note=step_note, extra_lines=()):
    """End a run, whatever happened: force off its VMs and keep their logs, call `stop` for anything else
    still running, write report.json and SUMMARY.txt (`note(step)` follows each step's name), and remove
    the scratch folder unless ROOMY_LAB_KEEP=1. Returns 0 if every step passed, 1 otherwise."""
    for folder in VMS:
        with contextlib.suppress(Exception):
            roomy("vm", "force-off", folder, timeout=20)
            collect_logs(folder, folder.name)
    if stop:
        stop()
    time.sleep(1)
    REPORT["processes_at_end"] = processes()
    REPORT["finished"] = time.strftime("%Y%m%d-%H%M%S")
    save()
    lines = [title, ""]
    for s in REPORT["steps"]:
        verdict = {True: "ok", False: "FAILED"}.get(s["ok"], "interrupted")
        lines.append(f"{verdict:11} {s.get('secs', ''):>7}  {s['name']}  {note(s)}")
    steps = REPORT["steps"]
    ok = sum(1 for s in steps if s["ok"] is True)
    failed = sum(1 for s in steps if s["ok"] is False)
    interrupted = sum(1 for s in steps if s["ok"] is None)
    lines += ["", f"{ok} ok, {failed} failed, {interrupted} interrupted", *extra_lines,
              f"processes left at the end: {REPORT['processes_at_end'] or 'none'}"]
    (OUT / "SUMMARY.txt").write_text("\n".join(lines) + "\n")
    with contextlib.suppress(OSError):
        print("\n" + "\n".join(lines))
    if not KEEP:
        shutil.rmtree(WORK, ignore_errors=True)
        with contextlib.suppress(OSError):
            (DATA / "scratch").rmdir()
    log(f"done. Everything is in {OUT}")
    return 0 if not failed and not interrupted and not REPORT.get("interrupted") else 1


def save():
    tmp = OUT / "report.json.tmp"
    tmp.write_text(json.dumps(REPORT, indent=1, default=str))
    os.replace(tmp, OUT / "report.json")


def sh(cmd, timeout=60, input=None, cwd=None, env=None, log_path=None):
    """Run a command. Returns {rc, out, err, secs}. `log_path` keeps the full combined output there. Never raises."""
    t0 = time.monotonic()
    try:
        if log_path:
            with open(log_path, "w") as out:
                p = subprocess.run(cmd, shell=isinstance(cmd, str), stdout=out, stderr=subprocess.STDOUT,
                                   text=True, errors="replace", timeout=timeout, input=input, cwd=cwd, env=env)
            r = {"rc": p.returncode, "out": "", "err": ""}
        else:
            p = subprocess.run(cmd, shell=isinstance(cmd, str), capture_output=True, text=True, errors="replace",
                               timeout=timeout, input=input, cwd=cwd, env=env)
            r = {"rc": p.returncode, "out": p.stdout[-6000:], "err": p.stderr[-6000:]}
    except subprocess.TimeoutExpired as e:
        r = {"rc": None, "timeout_s": timeout, "out": str(e.stdout or "")[-3000:], "err": str(e.stderr or "")[-3000:]}
    except OSError as e:
        r = {"rc": None, "out": "", "err": repr(e)}
    r["secs"] = round(time.monotonic() - t0, 2)
    return r


def roomy(*args, timeout=180):
    r = sh([str(ROOMY), *map(str, args)], timeout=timeout)
    r["cmd"] = "roomy " + " ".join(map(str, args[:2]))
    r["out"], r["err"] = r["out"].strip(), r["err"].strip()
    return r


@contextlib.contextmanager
def step(name):
    rec = {"name": name, "ok": None, "data": {}}
    REPORT["steps"].append(rec)
    log(f">>> {name}")
    t0 = time.monotonic()
    try:
        yield rec["data"]
        rec["ok"] = rec["data"].pop("ok", True)
    except Exception as e:
        rec["ok"] = False
        rec["error"] = repr(e)
        rec["trace"] = traceback.format_exc()
    finally:
        rec["secs"] = round(time.monotonic() - t0, 2)
        save()
        verdict = {True: "ok", False: "FAILED"}.get(rec["ok"], "interrupted")
        log(f"<<< {name}: {verdict} ({rec['secs']}s) {rec.get('error', '') or rec['data'].get('why', '')}")


def expect(d, condition, why):
    """Mark the current step failed (without aborting it) when a condition does not hold."""
    if not condition:
        d["ok"] = False
        d.setdefault("why", why)


def last_step_ok():
    """Whether the step that just ran passed."""
    return REPORT["steps"][-1]["ok"]


def in_view(window, d):
    """Whether the desktop lets the VM's window draw. Nothing that needs its picture can be checked otherwise."""
    hidden = bool(window.vm().get("window_suspended"))
    expect(d, not hidden, "roomy's window was covered, minimised or on another desktop, so it drew nothing: "
                          "run again and keep the window in view")
    return not hidden


def ssh_command(key, port, cmd, user="arch"):
    """The ssh command line that runs `cmd` in a lab guest whose SSH port is forwarded to `port` here."""
    return ["ssh", "-F", "/dev/null", "-i", key, "-p", str(port), "-o", "StrictHostKeyChecking=no",
            "-o", "UserKnownHostsFile=/dev/null", "-o", "BatchMode=yes", "-o", "IdentitiesOnly=yes",
            "-o", "ConnectTimeout=5", "-o", "LogLevel=ERROR", f"{user}@127.0.0.1", cmd]


def clock_lag(guest):
    """Seconds the guest's wall clock is behind this computer's (includes about 0.1s of SSH latency)."""
    host = time.time()
    try:
        return round(host - float(guest.g("date +%s.%N").split()[0]), 2)
    except (ValueError, IndexError):
        return None


def usage_socket(folder):
    """The control socket of a running VM (see Env::system and control::runtime_dir)."""
    base = os.environ.get("XDG_RUNTIME_DIR")
    runtime = Path(base) if base and Path(base).is_dir() else Path(tempfile.gettempdir())
    h = 0xcbf29ce484222325
    for byte in os.fsencode(str(Path(folder).resolve())):
        h = ((h ^ byte) * 0x100000001b3) & 0xffffffffffffffff
    return runtime / "roomy" / f"{h:016x}" / "control.sock"


def usage_sample(folder):
    """Ask the VM's supervisor for live usage over its control socket."""
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
        s.settimeout(10)
        s.connect(str(usage_socket(folder)))
        s.sendall(b'{"op":"usage"}\n')
        with s.makefile("r") as stream:
            return json.loads(stream.readline())


class Guest:
    ALIVE = "true"  # a command every shell of the guest's kind runs

    def __init__(self, folder, port, key, user="arch"):
        self.folder, self.port, self.key, self.user = str(folder), port, key, user

    def ssh(self, cmd, timeout=30, input=None):
        return sh(ssh_command(self.key, self.port, cmd, self.user), timeout=timeout, input=input)

    def g(self, cmd, timeout=30):
        r = self.ssh(cmd + " 2>&1", timeout=timeout)
        return r["out"].rstrip() + ("" if r["rc"] == 0 else f"\n[rc={r['rc']}] {r['err'].strip()}")

    def wait_ssh(self, timeout=300):
        t0 = time.monotonic()
        while time.monotonic() - t0 < timeout:
            if self.ssh(self.ALIVE, timeout=8)["rc"] == 0:
                return round(time.monotonic() - t0, 2)
            time.sleep(1)
        raise TimeoutError(f"guest did not answer over SSH within {timeout}s")

    def wait_ssh_gone(self, timeout=90):
        t0 = time.monotonic()
        while time.monotonic() - t0 < timeout:
            if self.ssh(self.ALIVE, timeout=4)["rc"] != 0:
                return round(time.monotonic() - t0, 2)
            time.sleep(0.5)
        raise TimeoutError("guest kept answering over SSH")

    def status(self):
        return roomy("vm", "status", self.folder)["out"]

    def wait_status(self, wanted, timeout=120):
        t0 = time.monotonic()
        while time.monotonic() - t0 < timeout:
            if self.status() == wanted:
                return round(time.monotonic() - t0, 2)
            time.sleep(0.25)
        raise TimeoutError(f"status stayed '{self.status()}', expected '{wanted}'")

    def boot_id(self):
        """Changes on every boot of the guest and never while it runs."""
        return self.g("cat /proc/sys/kernel/random/boot_id").strip() or None

    def uptime(self):
        try:
            return float(self.g("cat /proc/uptime").split()[0])
        except (ValueError, IndexError):
            return None


def processes(*programs):
    """Processes started since the run began whose program is one of `programs` (default: everything a VM consists of)."""
    programs = programs or ("roomy", "qemu-system-x86_64", "virtiofsd", "swtpm")
    found = []
    listed = subprocess.run(["pgrep", "-af", "|".join(programs)], capture_output=True, text=True, errors="replace").stdout
    for line in listed.splitlines():
        parts = line.split()
        if len(parts) > 1 and parts[0] not in BEFORE and os.path.basename(parts[1]) in programs and "doctor" not in parts[2:3]:
            found.append(line[:300])
    return found


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def require_base_image():
    if not BASE_IMAGE.is_file():
        raise RuntimeError(f"{BASE_IMAGE} is missing: run just lab-probe once first (it downloads the guest image)")


def new_key(folder):
    """A new SSH key pair in `folder` for reaching lab guests: (private key path, public key)."""
    key = str(Path(folder) / "id_ed25519")
    r = sh(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "roomy-lab", "-f", key])
    if r["rc"] != 0:
        raise RuntimeError(f"ssh-keygen failed: {r}")
    return key, Path(key + ".pub").read_text().strip()


def make_seed(iso, hostname, key_pub, first_boot=""):
    """Write a cloud-init seed image at `iso` that names the guest and lets `key_pub` in over SSH.
    `first_boot` is added to the settings the guest reads at its first boot."""
    folder = Path(iso).with_suffix("")
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "user-data").write_text(f"#cloud-config\nssh_pwauth: false\nssh_authorized_keys:\n  - {key_pub}\n{first_boot}")
    (folder / "meta-data").write_text(f"instance-id: {hostname}-{TS}\nlocal-hostname: {hostname}\n")
    r = sh(["xorriso", "-as", "mkisofs", "-output", str(iso), "-volid", "CIDATA", "-joliet", "-rock",
            str(folder / "user-data"), str(folder / "meta-data")])
    if r["rc"] != 0:
        raise RuntimeError(f"xorriso failed: {r}")


def create_vm(name, key_pub, extra=(), system="archlinux", image=None, first_boot=""):
    """Create a VM from a cloud image (the Arch one unless `image` is given) with a cloud-init seed that
    installs our SSH key and whatever else `first_boot` asks for."""
    seed = WORK / f"seed-{name}.iso"
    make_seed(seed, name, key_pub, first_boot)
    port = free_port()
    r = roomy("vm", "create", "--name", name, "--in", WORK / "vms", "--os", system, "--cpus", 4, "--memory", 4096,
              "--disk", 20, "--from-disk", image or BASE_IMAGE, "--iso", seed, "--forward", f"{port}:22", *extra)
    if r["rc"] != 0:
        raise RuntimeError(f"create failed: {r}")
    folder = WORK / "vms" / name
    VMS.append(folder)
    return folder, port, r


def collect_logs(folder, name):
    src = Path(folder) / "logs"
    if src.is_dir():
        shutil.copytree(src, OUT / "vm-logs" / name, dirs_exist_ok=True)
    cfg = Path(folder) / "roomy.toml"
    if cfg.is_file():
        shutil.copy(cfg, OUT / f"{name}-roomy.toml")


def main_vm_checks(key, key_pub):
    share_dir = WORK / "shared"
    share_dir.mkdir()
    (share_dir / "from-host.txt").write_text("written on the host\n")

    with step("main:create") as d:
        folder, port, created = create_vm("engine-main", key_pub, ["--share", f"labshare={share_dir}"])
        d["create"] = created
        d["folder_listing"] = sh(["ls", "-la", str(folder)])["out"]
        d["config"] = (folder / "roomy.toml").read_text()
    if not VMS:
        return
    vm = Guest(folder, port, key)

    with step("main:start-cold") as d:
        d["status_before"] = vm.status()
        d["start"] = roomy("vm", "start", vm.folder)
        expect(d, d["start"]["rc"] == 0 and d["start"]["out"] == "running", "start did not report 'running'")
        d["status"] = vm.status()
        d["processes"] = processes()
        d["boot_to_ssh_s"] = vm.wait_ssh()
        d["cloud_init"] = vm.g("sudo cloud-init status --wait", timeout=240)
        d["guest"] = vm.g("uname -r; nproc; free -m | sed -n 2p; systemctl is-active qemu-guest-agent; "
                          "sudo cat /sys/class/dmi/id/product_uuid")
        d["start_again"] = roomy("vm", "start", vm.folder)
        expect(d, d["start_again"]["rc"] == 1, "a second start should be refused")
    if vm.status() != "running":
        log("the VM is not running. Skipping the lifecycle checks")
        collect_logs(folder, "engine-main")
        return

    with step("main:shared-folder") as d:
        # The guest is told about the folder through the firmware tables and mounts it by itself.
        d["systemd"] = vm.g("systemctl --version | head -n 1")
        d["mounted_by_itself"] = vm.g("findmnt -no SOURCE,FSTYPE,OPTIONS /mnt/labshare || echo not-mounted")
        d["told_to_mount"] = vm.g("sudo cat /run/credentials/@system/fstab.extra 2>&1 | head -n 5")
        expect(d, "virtiofs" in d["mounted_by_itself"],
               "the guest did not mount the shared folder by itself. See systemd's version and what it was told")
        if "virtiofs" not in d["mounted_by_itself"]:
            d["mount"] = vm.g("sudo mkdir -p /mnt/labshare && sudo mount -t virtiofs labshare /mnt/labshare")
        d["listing"] = vm.g("ls -lan /mnt/labshare")
        d["guest_write"] = vm.g("echo from-guest > /mnt/labshare/from-guest.txt && cat /mnt/labshare/from-host.txt")
        d["host_view"] = sh(["ls", "-lan", str(share_dir)])["out"]
        expect(d, (share_dir / "from-guest.txt").is_file() and "written on the host" in d["guest_write"],
               "the shared folder did not work in both directions")

    with step("main:grow-disk") as d:
        # The disk is made larger while the guest runs. Its helper has to do the rest.
        script = (REPO / "crates/core/src/grow-disk.sh").read_text()
        d["install"] = vm.ssh("sudo sh -s", timeout=60, input=script)
        d["before"] = vm.g("lsblk -b; findmnt -bno SIZE,FSTYPE /")
        d["size_before"] = vm.g("findmnt -bno SIZE /").strip()
        d["grow"] = roomy("vm", "set", vm.folder, "--disk", 30)
        for _ in range(20):
            size = vm.g("findmnt -bno SIZE /").strip()
            if size.isdigit() and int(size) > 28 << 30:
                break
            time.sleep(1)
        d["after"] = vm.g("lsblk -b; findmnt -bno SIZE,FSTYPE /")
        d["helper"] = vm.g("sudo journalctl -b -u roomy-grow-disk --no-pager | tail -n 40; "
                           "systemctl is-enabled roomy-grow-disk")
        expect(d, d["install"]["rc"] == 0, "the guest's growth helper was not installed")
        expect(d, d["grow"]["rc"] == 0, "the disk could not be grown")
        expect(d, size.isdigit() and int(size) > 28 << 30 and d["size_before"].isdigit()
               and int(size) > int(d["size_before"]), "the guest's file system did not grow with its disk")

    with step("main:usage") as d:
        d["first"] = usage_sample(folder)
        time.sleep(3)
        d["second"] = usage_sample(folder)
        configured = 4096 << 20
        for name in ("first", "second"):
            reply = d[name]
            sample = reply.get("usage") or {}
            expect(d, reply.get("ok") is True and sample, f"the {name} usage request failed or gave no sample")
            expect(d, sample.get("cpus") == 4, f"{name} sample: expected 4 processors")
            held = sample.get("memory_held")
            expect(d, type(held) is int and held > 0, f"{name} sample: missing or invalid host memory")
            cpu = sample.get("cpu_ms")
            expect(d, type(cpu) is int and cpu >= 0, f"{name} sample: missing or invalid processor time")
            memory = sample.get("memory") or {}
            total, available = memory.get("total"), memory.get("available")
            expect(d, type(total) is int and type(available) is int and 0 < available <= total,
                   f"{name} sample: guest memory is not usable: {memory}")
            expect(d, type(total) is int and abs(total - configured) <= configured * 0.15,
                   f"{name} sample: guest reported {total} bytes, configured {configured}")
        if d.get("ok", True):
            expect(d, d["second"]["usage"]["cpu_ms"] >= d["first"]["usage"]["cpu_ms"],
                   "guest processor time went backwards")
        guest = vm.g("grep -E '^(MemTotal|MemAvailable):' /proc/meminfo")
        d["guest_meminfo"] = guest
        stats = {}
        for line in guest.splitlines():
            parts = line.split()
            name = parts[0].rstrip(":") if parts else ""
            if name in ("MemTotal", "MemAvailable") and len(parts) > 1 and parts[1].isdigit():
                stats[name] = int(parts[1]) * 1024
        reported = (d["second"].get("usage") or {}).get("memory")
        if d.get("ok", True) and "MemTotal" in stats and "MemAvailable" in stats:
            d["guest_memory"] = stats
            tolerance = reported["total"] * 0.10
            expect(d, abs(stats["MemTotal"] - reported["total"]) <= tolerance,
                   f"guest MemTotal {stats['MemTotal']} differs from {reported['total']}")
            expect(d, abs(stats["MemAvailable"] - reported["available"]) <= tolerance,
                   f"guest MemAvailable {stats['MemAvailable']} differs from {reported['available']}")
        else:
            expect(d, False, "could not compare the sample with the guest's /proc/meminfo")

    with step("main:pause-resume") as d:
        d["lag_before_s"] = clock_lag(vm)
        d["pause"] = roomy("vm", "pause", vm.folder)
        d["status_paused"] = vm.status()
        d["ssh_while_paused_rc"] = vm.ssh("true", timeout=4)["rc"]
        time.sleep(6)
        d["resume"] = roomy("vm", "resume", vm.folder)
        d["status_resumed"] = vm.status()
        d["lag_after_resume_s"] = clock_lag(vm)
        expect(d, d["status_paused"] == "paused" and d["status_resumed"] == "running", "pause/resume states are wrong")
        expect(d, d["lag_after_resume_s"] is not None and abs(d["lag_after_resume_s"]) < 1.5,
               "the guest clock was not corrected after resume")

    for cycle in (1, 2):
        with step(f"main:suspend-{cycle}") as d:
            vm.g("sudo systemctl is-active roomy-ticker || sudo systemd-run --unit=roomy-ticker --collect "
                 "bash -c 'while :; do date +%s.%N >> /var/tmp/ticks; sleep 0.5; done'")
            time.sleep(2)
            d["uptime_before"] = vm.uptime()
            d["boot_id_before"] = vm.boot_id()
            d["suspend"] = roomy("vm", "suspend", vm.folder, timeout=600)
            expect(d, d["suspend"]["rc"] == 0 and d["suspend"]["out"] == "suspended", "suspend did not report 'suspended'")
            d["became_suspended_after_s"] = vm.wait_status("suspended", timeout=60)
            time.sleep(1)
            d["processes_after"] = processes()
            expect(d, not d["processes_after"], "processes were left running after suspend")
            d["state_dir"] = sh(["ls", "-la", str(folder / "state")])["out"]
            d["state_on_disk"] = sh(["du", "-sh", str(folder / "state")])["out"].strip()
            d["pause_refused"] = roomy("vm", "pause", vm.folder)
        if vm.status() != "suspended":
            break
        time.sleep(6)
        with step(f"main:continue-{cycle}") as d:
            d["start"] = roomy("vm", "start", vm.folder)
            expect(d, d["start"]["out"] == "running (continued from saved state)", "start did not continue from the saved state")
            d["ssh_after_s"] = vm.wait_ssh(timeout=120)
            d["start_to_ssh_s"] = round(d["start"]["secs"] + d["ssh_after_s"], 2)
            d["uptime_after"] = vm.uptime()
            d["lag_after_continue_s"] = clock_lag(vm)
            d["ticker"] = vm.g("systemctl is-active roomy-ticker; wc -l < /var/tmp/ticks")
            d["share_after"] = vm.g("cat /mnt/labshare/from-host.txt && echo cycle-%d >> /mnt/labshare/from-guest.txt && echo share-ok" % cycle)
            d["state_dir_after"] = sh(["ls", "-la", str(folder / "state")])["out"]
            d["supervisor_log"] = sh(["tail", "-n", "6", str(folder / "logs" / "supervisor.log")])["out"]
            previous = REPORT["steps"][-2]["data"].get("uptime_before")
            expect(d, d["uptime_after"] and previous and d["uptime_after"] > previous, "the guest rebooted instead of continuing")
            d["boot_id_after"] = vm.boot_id()
            expect(d, d["boot_id_after"] and d["boot_id_after"] == REPORT["steps"][-2]["data"].get("boot_id_before"),
                   "the guest rebooted instead of continuing")
            expect(d, "share-ok" in d["share_after"], "the shared folder stopped working after continuing")
            expect(d, d["lag_after_continue_s"] is not None and abs(d["lag_after_continue_s"]) < 1.5,
                   "the guest clock was not corrected after continuing")
            expect(d, "suspend.state" not in d["state_dir_after"], "the saved state was not removed after continuing")

    with step("main:restart") as d:
        d["boot_id_before"] = vm.boot_id()
        d["restart"] = roomy("vm", "restart", vm.folder)
        d["ssh_gone_after_s"] = vm.wait_ssh_gone()
        d["ssh_back_after_s"] = vm.wait_ssh()
        d["boot_id_after"] = vm.boot_id()
        d["uptime_after"] = vm.uptime()
        d["status"] = vm.status()
        expect(d, d["boot_id_before"] and d["boot_id_after"] and d["boot_id_after"] != d["boot_id_before"],
               "the guest did not restart")
        expect(d, d["status"] == "running", "the VM is not reported as running after the restart")

    with step("main:shutdown") as d:
        d["shutdown"] = roomy("vm", "shutdown", vm.folder)
        d["off_after_s"] = vm.wait_status("off", timeout=180)
        time.sleep(1)
        d["processes_after"] = processes()
        expect(d, not d["processes_after"], "processes were left running after shutdown")

    with step("main:force-off") as d:
        d["start"] = roomy("vm", "start", vm.folder)
        vm.wait_ssh()
        d["force_off"] = roomy("vm", "force-off", vm.folder)
        d["off_after_s"] = vm.wait_status("off", timeout=30)
        expect(d, d["force_off"]["rc"] == 0, "force-off failed")

    with step("main:killed-supervisor") as d:
        d["start"] = roomy("vm", "start", vm.folder)
        vm.wait_ssh()
        supervisors = [line.split()[0] for line in processes("roomy") if vm.folder in line]
        d["supervisor_pids"] = supervisors
        expect(d, supervisors, "the VM's supervisor was not found")
        for pid in supervisors:
            sh(["kill", "-9", pid])
        time.sleep(4)
        d["processes_after_kill"] = processes("qemu-system-x86_64", "virtiofsd", "swtpm")
        d["status_after_kill"] = vm.status()
        expect(d, not d["processes_after_kill"], "QEMU kept running without a supervisor")
        expect(d, d["status_after_kill"] == "off", "status is not 'off' after the supervisor was killed")
        d["start_after_kill"] = roomy("vm", "start", vm.folder)
        expect(d, d["start_after_kill"]["rc"] == 0, "the VM would not start again")
        d["ssh_s"] = vm.wait_ssh()
        d["force_off"] = roomy("vm", "force-off", vm.folder)
        vm.wait_status("off", timeout=30)

    collect_logs(folder, "engine-main")


def qmp_connect(path, timeout=30):
    """Opens QEMU's control socket at `path` and returns a function that runs one command."""
    deadline = time.monotonic() + timeout
    while True:
        try:
            link = socket.socket(socket.AF_UNIX)
            link.connect(path)
            break
        except OSError:
            link.close()
            if time.monotonic() > deadline:
                raise
            time.sleep(0.2)
    lines = link.makefile("rw")
    lines.readline()

    def run(command, **arguments):
        lines.write(json.dumps({"execute": command, "arguments": arguments}) + "\n")
        lines.flush()
        while True:
            reply = json.loads(lines.readline())
            if "return" in reply or "error" in reply:
                return reply

    run("qmp_capabilities")
    return run


def older_saved_state_checks(key, key_pub):
    """A state saved before every VM got its memory-reporting device must still load."""
    folder, port, _ = create_vm("engine-older", key_pub)
    guest = Guest(folder, port, key)
    with step("older:saved-state-loads") as d:
        d["start"] = roomy("vm", "start", folder)
        guest.wait_ssh()
        # QEMU exactly as roomy starts it, less the new device: what an older roomy ran.
        command = None
        for entry in Path("/proc").glob("[0-9]*/cmdline"):
            with contextlib.suppress(OSError):
                words = entry.read_bytes().split(b"\0")[:-1]
                if b"guest=engine-older" in words and b"-qmp" in words:
                    command = [word.decode() for word in words]
        expect(d, command, "the VM's QEMU was not found")
        roomy("vm", "force-off", folder)
        guest.wait_status("off")
        if not command:
            return
        at = next((i for i, word in enumerate(command) if word.startswith("virtio-balloon-pci")), None)
        expect(d, at is not None, "roomy started QEMU without the memory-reporting device")
        if at is None:
            return
        old = command[: at - 1] + command[at + 1 :]
        control = old[old.index("-qmp") + 1].split(",")[0].removeprefix("unix:")
        os.makedirs(os.path.dirname(control), mode=0o700, exist_ok=True)
        state = Path(folder) / "state" / "suspend.state"
        state.parent.mkdir(exist_ok=True)
        with open(OUT / "older-qemu.log", "w") as output:
            qemu = subprocess.Popen(old, stdin=subprocess.DEVNULL, stdout=output, stderr=output)
        try:
            run = qmp_connect(control)
            run("cont")
            guest.wait_ssh()
            d["boot_id_before"] = guest.boot_id()
            run("stop")
            # The same way roomy saves a state.
            run("migrate-set-capabilities", capabilities=[{"capability": "mapped-ram", "state": True},
                                                          {"capability": "multifd", "state": True}])
            run("migrate-set-parameters", **{"multifd-channels": 4, "max-bandwidth": 1 << 40})
            d["save"] = run("migrate", uri=f"file:{state}")
            saved = None
            for _ in range(240):
                saved = run("query-migrate").get("return", {}).get("status")
                if saved in ("completed", "failed"):
                    break
                time.sleep(0.5)
            d["saved"] = saved
            run("quit")
            qemu.wait(timeout=30)
        finally:
            if qemu.poll() is None:
                qemu.kill()
        expect(d, d.get("saved") == "completed", "the state could not be saved without the device")
        shutil.copy(Path(folder) / "roomy.toml", state.with_name("suspend.toml"))
        d["status"] = guest.status()
        expect(d, d["status"] == "suspended", "roomy does not take the VM for suspended")
        d["continue"] = roomy("vm", "start", folder)
        expect(d, d["continue"]["rc"] == 0, "the older state did not load")
        if d["continue"]["rc"] == 0:
            guest.wait_ssh(timeout=60)
            d["boot_id_after"] = guest.boot_id()
            expect(d, d["boot_id_after"] == d["boot_id_before"], "the guest did not carry on where it was saved")
            d["usage"] = usage_sample(folder)
        roomy("vm", "force-off", folder)
        collect_logs(folder, "older")


def gpu_vm_checks(key, key_pub):
    with step("gpu:create-and-start") as d:
        folder, port, created = create_vm("engine-gpu", key_pub, ["--gpu"])
        vm = Guest(folder, port, key)
        d["start"] = roomy("vm", "start", vm.folder)
        expect(d, d["start"]["rc"] == 0, "the GPU-accelerated VM did not start")
        d["boot_to_ssh_s"] = vm.wait_ssh()
        d["guest_drm"] = vm.g("sudo dmesg | grep -iE 'virgl|virtio_gpu' | tail -n 4")
    with step("gpu:suspend-refused") as d:
        d["suspend"] = roomy("vm", "suspend", vm.folder)
        d["status"] = vm.status()
        d["still_answers"] = vm.ssh("true")["rc"] == 0
        expect(d, d["suspend"]["rc"] == 1 and "GPU acceleration" in d["suspend"]["err"], "suspend was not refused with an explanation")
        expect(d, d["status"] == "running" and d["still_answers"], "the guest did not keep running")
    with step("gpu:pause-resume-force-off") as d:
        d["pause"] = roomy("vm", "pause", vm.folder)
        d["resume"] = roomy("vm", "resume", vm.folder)
        d["force_off"] = roomy("vm", "force-off", vm.folder)
        vm.wait_status("off", timeout=30)
    collect_logs(folder, "engine-gpu")


def main():
    start_run("engine")
    status = 1
    try:
        with step("build") as d:
            d["cargo"] = sh("cargo build --release 2>&1 | tail -n 3", timeout=900)
            d["version"] = roomy("--version")
            expect(d, d["version"]["rc"] == 0, "the roomy program could not be built")
        with step("doctor") as d:
            r = roomy("doctor", "--report-file", OUT / "doctor.txt")
            d["rc"] = r["rc"]
            expect(d, r["rc"] == 0, "roomy doctor reports problems. See doctor.txt")
        if all(s["ok"] for s in REPORT["steps"]) or os.environ.get("ROOMY_LAB_IGNORE_DOCTOR") == "1":
            with step("prepare") as d:
                require_base_image()
                key, key_pub = new_key(WORK)
                d["work_filesystem"] = sh(["df", "-hT", str(WORK)])["out"]
            if REPORT["steps"][-1]["ok"]:
                main_vm_checks(key, key_pub)
                older_saved_state_checks(key, key_pub)
                gpu_vm_checks(key, key_pub)
    except KeyboardInterrupt:
        log("interrupted")
        REPORT["interrupted"] = True
    finally:
        status = finish_run(f"roomy engine check {TS}")
    return status


if __name__ == "__main__":
    sys.exit(main())
