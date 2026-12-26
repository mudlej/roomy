#!/usr/bin/env python3
"""Lab run for a Windows 10 or Windows 11 guest, against real QEMU and a real desktop session.
Runs inside the Arch lab box (distrobox.ini).

Finds out what a Windows guest can and cannot do in Roomy, instead of assuming it: installs Windows 11
or Windows 10 in Roomy's window without anyone answering its questions, then checks from inside it the
security chip (TPM), Secure Boot, the disk and the network card it found, the helpers from the address
the window shows, the clock after Pause and Suspend, Restart, the clipboard, sound, the pointer, the
keyboard and shutting down. Two more steps only look: whether the screen can be made to follow the
window, and whether a shared folder can be reached, neither of which Roomy offers for Windows yet.
A window will appear on your screen. Leave it alone and in view while this runs.

Windows comes from Microsoft's evaluation download (about 8 GB for Windows 11, 5 GB for Windows 10,
kept in work/lab/cache), or from the image named by ROOMY_LAB_WINDOWS_ISO, which has to be one that
installs without a product key. Needs about 45 GB (Windows 11) or 30 GB (Windows 10) of free space
under work/. Everything is written to work/lab/results/windows-<timestamp>/ or
work/lab/results/windows10-<timestamp>/ (also work/lab/results/latest-windows or latest-windows10).

Usage: just lab-windows        (Windows 11, about an hour after the download. Installing Windows takes most of it)
       just lab-windows 10     (Windows 10, the same checks)
"""
import base64
import contextlib
import os
import re
import secrets
import shutil
import stat
import sys
import time
from dataclasses import dataclass
from datetime import datetime
from pathlib import Path

import engine_check as ec
import gui_check as gc

log, sh, roomy, step, expect = ec.log, ec.sh, ec.roomy, ec.step, ec.expect
last_step_ok, in_view = ec.last_step_ok, ec.in_view


@dataclass(frozen=True)
class Windows:
    id: str
    label: str
    other: str
    address: str
    cache: str
    disk_gb: int
    free_gb: int
    build_range: tuple[int, int]


VERSIONS = {
    "11": Windows(
        id="windows", label="Windows 11", other="windows10",
        address="https://go.microsoft.com/fwlink/?LinkId=2382600&clcid=0x409&culture=en-us&country=us",
        cache="windows-11-enterprise-evaluation.iso", disk_gb=64, free_gb=45,
        build_range=(22000, 1 << 31),
    ),
    "10": Windows(
        id="windows10", label="Windows 10", other="windows",
        address="https://go.microsoft.com/fwlink/p/?LinkID=2208844&clcid=0x409&culture=en-us&country=us",
        cache="windows-10-enterprise-evaluation.iso", disk_gb=40, free_gb=30,
        build_range=(0, 22000),
    ),
}
DEFAULT_VERSION = "11"
USAGE = "usage: just lab-windows [10]    (no argument runs Windows 11, 10 runs Windows 10)"

DRIVERS = "https://fedorapeople.org/groups/virt/virtio-win/direct-downloads/stable-virtio/virtio-win-gt-x64.msi"
WINFSP = "https://github.com/winfsp/winfsp/releases/download/v2.1/winfsp-2.1.25156.msi"
WINFSP_SHA256 = "073A70E00F77423E34BED98B86E600DEF93393BA5822204FAC57A29324DB9F7A"
USER = "lab"
PASSWORD = secrets.token_urlsafe(18) + "Aa1!"

TYPING_BOX = r"""
Add-Type -AssemblyName System.Windows.Forms
function note($line) { Add-Content C:\lab\box.txt $line }
$form = New-Object System.Windows.Forms.Form
$form.Text = 'roomy lab'; $form.TopMost = $true; $form.WindowState = 'Maximized'
$box = New-Object System.Windows.Forms.TextBox
$box.Multiline = $true; $box.Dock = 'Fill'; $box.Font = New-Object System.Drawing.Font('Consolas', 28)
$form.Add_Shown({ note 'shown' })
$form.Add_Activated({ note 'in front' })
$form.Add_Deactivate({ note 'behind' })
$box.Add_MouseDown({ note "click $($_.Button) $($_.X) $($_.Y)" })
$box.Add_KeyDown({ note "key $($_.KeyCode)"; if ($_.KeyCode -eq 'Return') { Set-Content C:\lab\typed.txt $box.Text; $form.Close() } })
$timer = New-Object System.Windows.Forms.Timer; $timer.Interval = 45000
$timer.Add_Tick({ note "gave up with: $($box.Text)"; $form.Close() })
$timer.Start(); $form.Controls.Add($box)
[System.Windows.Forms.Application]::Run($form)
"""

ANSWERS = """<?xml version="1.0" encoding="utf-8"?>
<unattend xmlns="urn:schemas-microsoft-com:unattend" xmlns:wcm="http://schemas.microsoft.com/WMIConfig/2002/State">
  <settings pass="windowsPE">
    <component name="Microsoft-Windows-International-Core-WinPE" processorArchitecture="amd64" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS">
      <SetupUILanguage><UILanguage>en-US</UILanguage></SetupUILanguage>
      <InputLocale>en-US</InputLocale>
      <SystemLocale>en-US</SystemLocale>
      <UILanguage>en-US</UILanguage>
      <UserLocale>en-US</UserLocale>
    </component>
    <component name="Microsoft-Windows-Setup" processorArchitecture="amd64" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS">
      <DiskConfiguration>
        <Disk wcm:action="add">
          <DiskID>0</DiskID>
          <WillWipeDisk>true</WillWipeDisk>
          <CreatePartitions>
            <CreatePartition wcm:action="add"><Order>1</Order><Type>EFI</Type><Size>300</Size></CreatePartition>
            <CreatePartition wcm:action="add"><Order>2</Order><Type>MSR</Type><Size>16</Size></CreatePartition>
            <CreatePartition wcm:action="add"><Order>3</Order><Type>Primary</Type><Extend>true</Extend></CreatePartition>
          </CreatePartitions>
          <ModifyPartitions>
            <ModifyPartition wcm:action="add"><Order>1</Order><PartitionID>1</PartitionID><Format>FAT32</Format><Label>System</Label></ModifyPartition>
            <ModifyPartition wcm:action="add"><Order>2</Order><PartitionID>3</PartitionID><Format>NTFS</Format><Label>Windows</Label><Letter>C</Letter></ModifyPartition>
          </ModifyPartitions>
        </Disk>
      </DiskConfiguration>
      <ImageInstall>
        <OSImage>
          <InstallTo><DiskID>0</DiskID><PartitionID>3</PartitionID></InstallTo>
          <InstallFrom><MetaData wcm:action="add"><Key>/IMAGE/INDEX</Key><Value>1</Value></MetaData></InstallFrom>
        </OSImage>
      </ImageInstall>
      <UserData><AcceptEula>true</AcceptEula></UserData>
    </component>
  </settings>
  <settings pass="oobeSystem">
    <component name="Microsoft-Windows-International-Core" processorArchitecture="amd64" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS">
      <InputLocale>en-US</InputLocale>
      <SystemLocale>en-US</SystemLocale>
      <UILanguage>en-US</UILanguage>
      <UserLocale>en-US</UserLocale>
    </component>
    <component name="Microsoft-Windows-Shell-Setup" processorArchitecture="amd64" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS">
      <OOBE>
        <HideEULAPage>true</HideEULAPage>
        <HideOnlineAccountScreens>true</HideOnlineAccountScreens>
        <HideWirelessSetupInOOBE>true</HideWirelessSetupInOOBE>
        <ProtectYourPC>3</ProtectYourPC>
      </OOBE>
      <UserAccounts>
        <LocalAccounts>
          <LocalAccount wcm:action="add">
            <Name>{user}</Name>
            <Group>Administrators</Group>
            <Password><Value>{password}</Value><PlainText>true</PlainText></Password>
          </LocalAccount>
        </LocalAccounts>
      </UserAccounts>
      <AutoLogon>
        <Enabled>true</Enabled>
        <Username>{user}</Username>
        <Password><Value>{password}</Value><PlainText>true</PlainText></Password>
        <LogonCount>999</LogonCount>
      </AutoLogon>
      <FirstLogonCommands>
        <SynchronousCommand wcm:action="add">
          <Order>1</Order>
          <CommandLine>powershell -NoProfile -ExecutionPolicy Bypass -Command "Get-PSDrive -PSProvider FileSystem | ForEach-Object {{ $s = $_.Root + 'roomy-lab.ps1'; if (Test-Path $s) {{ &amp; $s }} }}"</CommandLine>
        </SynchronousCommand>
      </FirstLogonCommands>
    </component>
  </settings>
</unattend>
""".format(user=USER, password=PASSWORD)

# Run once on the guest's desktop when Windows is installed: lets this script in over SSH. Windows fetches
# its SSH service from Microsoft, so this also shows whether the guest reaches the network.
FIRST_LOGON = r"""
Start-Transcript C:\roomy-lab.log
$ProgressPreference = 'SilentlyContinue'
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
New-Item -ItemType Directory -Force C:\lab | Out-Null
for ($i = 0; $i -lt 15; $i++) {
    try { Add-WindowsCapability -Online -Name OpenSSH.Server~~~~0.0.1.0 -ErrorAction Stop; break }
    catch { Write-Output "attempt ${i}: $_"; Start-Sleep 20 }
}
New-Item -ItemType Directory -Force C:\ProgramData\ssh | Out-Null
Copy-Item "$here\authorized_keys" C:\ProgramData\ssh\administrators_authorized_keys
icacls C:\ProgramData\ssh\administrators_authorized_keys /inheritance:r /grant "*S-1-5-32-544:F" /grant "*S-1-5-18:F"
New-NetFirewallRule -Name roomy-lab-ssh -DisplayName "roomy lab" -Enabled True -Direction Inbound -Protocol TCP -Action Allow -LocalPort 22
powercfg /change monitor-timeout-ac 0
powercfg /change standby-timeout-ac 0
$sshConfig = 'C:\ProgramData\ssh\sshd_config'
if (Test-Path $sshConfig) {
    $kept = @([IO.File]::ReadAllLines($sshConfig) | Where-Object { $_ -notmatch '^\s*#?\s*(PasswordAuthentication|PubkeyAuthentication)\b' })
    [IO.File]::WriteAllLines($sshConfig, [string[]](@('PubkeyAuthentication yes', 'PasswordAuthentication no') + $kept))
}
Set-Service sshd -StartupType Automatic
Start-Service sshd
Stop-Transcript
"""


def b64(text, encoding="utf-8"):
    return base64.b64encode(text.encode(encoding)).decode()


def guest_wrote(shared, name, marker):
    """Whether the guest left `marker` at the start of regular file `name` in `shared`, following no links."""
    try:
        dir_fd = os.open(shared, os.O_RDONLY | os.O_DIRECTORY)
    except OSError:
        return False
    try:
        fd = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=dir_fd)
    except OSError:
        return False
    finally:
        os.close(dir_fd)
    try:
        if not stat.S_ISREG(os.fstat(fd).st_mode):
            return False
        data = bytearray()
        while len(data) < len(marker):
            chunk = os.read(fd, len(marker) - len(data))
            if not chunk:
                break
            data.extend(chunk)
        return bytes(data) == marker
    finally:
        os.close(fd)


class Guest(ec.Guest):
    ALIVE = "exit 0"

    def ps(self, script, timeout=60):
        """Runs PowerShell in the guest and gives back what it printed, errors included."""
        wrapped = "$ProgressPreference = 'SilentlyContinue'\n& {\n%s\n} 2>&1 | Out-String -Width 220" % script
        command = "powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -EncodedCommand " + b64(wrapped, "utf-16-le")
        r = self.ssh(command, timeout=timeout)
        return r["out"].strip() + ("" if r["rc"] == 0 else f"\n[rc={r['rc']}] {r['err'].strip()[-600:]}")

    def on_desktop(self, name, script, style="Hidden"):
        """Runs PowerShell on the guest's desktop, as the user who is logged in there: a command that comes
        in over SSH sees neither the screen nor the clipboard. Does not wait for it to finish."""
        path = rf"C:\lab\{name}.ps1"
        task = f"powershell -NoProfile -ExecutionPolicy Bypass -WindowStyle {style} -File {path}"
        return self.ps(
            f"[IO.File]::WriteAllText('{path}', [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('{b64(script)}')))\n"
            f"schtasks /create /tn roomy-{name} /tr '{task}' /sc once /st 00:00 /it /ru {USER} /rl highest /f\n"
            f"schtasks /run /tn roomy-{name}")

    def read(self, path):
        return self.ps(f"Get-Content -Raw '{path}'")

    def booted_at(self):
        """The guest's last boot time, or None when Windows did not report one."""
        told = self.ps("(Get-CimInstance Win32_OperatingSystem).LastBootUpTime.ToString('o')").strip()
        try:
            return datetime.fromisoformat(told)
        except ValueError:
            return None

    def clock_lag(self):
        """Seconds the guest's clock is behind this computer's (includes what the answer takes to come back)."""
        told = self.ps("[DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()")
        try:
            return round(time.time() - int(told.strip().splitlines()[-1]) / 1000, 2)
        except (ValueError, IndexError):
            return None


def choose(args):
    if len(args) > 1 or (args and args[0] not in VERSIONS):
        raise SystemExit(USAGE)
    return VERSIONS[args[0] if args else DEFAULT_VERSION]


def installation_image(d, windows):
    named = os.environ.get("ROOMY_LAB_WINDOWS_ISO")
    if named:
        d["given"] = named
        if not Path(named).is_file():
            raise RuntimeError(f"ROOMY_LAB_WINDOWS_ISO names {named}, which is not a file")
        return Path(named)
    image = ec.DATA / "cache" / windows.cache
    if image.is_file():
        d["cached"] = True
        return image
    image.parent.mkdir(parents=True, exist_ok=True)
    partial = image.parent / f"{image.name}.part"
    log(f"    downloading {windows.label} from Microsoft")
    started, attempts, fruitless, size = time.time(), 0, 0, partial.stat().st_size if partial.is_file() else 0
    while True:
        # Microsoft's servers cut the connection every few gigabytes and sometimes answer nothing at all. Each
        # attempt carries on where the file ends. Curl's own --retry would start its attempt over instead.
        fetched = sh(["curl", "-fL", "--proto", "=https", "-C", "-", "--speed-limit", "1024", "--speed-time", "60",
                      "-sS", "-o", str(partial), windows.address], timeout=4 * 3600)
        before, size = size, partial.stat().st_size if partial.is_file() else 0
        attempts += 1
        fruitless = 0 if size > before else fruitless + 1
        if fetched["rc"] == 0 or fruitless == 6:
            break
        log(f"    the download stopped at {size >> 20} MB ({fetched['err'].strip()}). Carrying on")
        time.sleep(10 * fruitless)
    d["downloaded_bytes"], d["download_s"], d["download_attempts"] = size, round(time.time() - started, 1), attempts
    # Microsoft publishes no checksum for it. An image this small is an error page or a cut-off download.
    if fetched["rc"] != 0 or size < 3 << 30:
        raise RuntimeError(f"Windows could not be downloaded from Microsoft: {fetched}")
    os.replace(partial, image)
    return image


def answers_disc(key_pub):
    """A second disc Windows' setup reads its answers from, so that nobody has to give them."""
    folder = ec.WORK / "answers"
    folder.mkdir()
    os.chmod(folder, 0o700)
    files = {"Autounattend.xml": ANSWERS, "roomy-lab.ps1": FIRST_LOGON, "authorized_keys": key_pub + "\n"}
    for name, content in files.items():
        path = folder / name
        path.write_text(content if name == "authorized_keys" else content.replace("\n", "\r\n"))
        os.chmod(path, 0o600)
    disc = ec.WORK / "answers.iso"
    made = sh(["xorriso", "-as", "mkisofs", "-output", str(disc), "-volid", "ROOMYLAB", "-joliet", "-rock",
               *(str(folder / name) for name in files)])
    if made["rc"] != 0:
        raise RuntimeError(f"xorriso failed: {made}")
    os.chmod(disc, 0o600)
    if re.search(r"[\s,]", str(disc)):
        raise RuntimeError(f"the path {disc} holds a space or a comma, which this script cannot pass on to QEMU")
    return disc


def remove_answers():
    """Delete the answer folder and its disc image once Windows no longer needs them."""
    with contextlib.suppress(OSError):
        (ec.WORK / "answers.iso").unlink()
    shutil.rmtree(ec.WORK / "answers", ignore_errors=True)


def window_pictures(windows):
    """The parts of the window that differ for Windows before there is a VM: the download list and the
    "New Virtual Machine" dialog."""
    with step("window:downloads-and-create") as d:
        window = gc.Window("dialogs", seconds=120)
        try:
            window.wait_for_facts()
            d["downloads_opened"] = window.tell("open", f"downloads:{windows.id}")
            time.sleep(4)
            d["downloads_shot"] = window.shot(f"downloads-{windows.id}")
            d["downloads"] = window.facts().get("downloads")
            d["create_opened"] = window.tell("open", f"create:{windows.id}")
            time.sleep(2)
            d["create_shot"] = window.shot(f"create-{windows.id}")
            expect(d, (d["downloads"] or {}).get("selected") == windows.id,
                   f"the download window does not list {windows.label}")
            expect(d, d["downloads_shot"] and d["create_shot"], "the window could not be pictured")
        finally:
            d["window"] = window.stop()
        expect(d, d["window"]["exit_status"] == 0, "the window did not exit cleanly")
        expect(d, not d["window"]["gtk_complaints"], "the window toolkit printed warnings. See dialogs-window.log")


def wait_for_installation(window, guest, folder, d, limit=100 * 60):
    """Pictures the window while Windows installs itself. Seconds until the guest answers over SSH, or None."""
    disk = folder / "disk.qcow2"
    t0, pictures, next_picture = time.monotonic(), 0, 20
    d["progress"] = progress = []
    while time.monotonic() - t0 < limit:
        elapsed = round(time.monotonic() - t0)
        if guest.ssh(guest.ALIVE, timeout=8)["rc"] == 0:
            return elapsed
        vm = window.vm()
        if not window.alive() or vm.get("state") == "off":
            d["stopped"] = f"the VM was {vm.get('state')} after {elapsed} s"
            return None
        if elapsed >= next_picture:
            window.shot(f"install-{pictures:02d}")
            progress.append({"at_s": elapsed, "disk_mb": disk.stat().st_size >> 20, "state": vm.get("state"),
                             "in_view": not vm.get("window_suspended"), "picture_size": vm.get("picture_size")})
            ec.save()
            pictures += 1
            next_picture = elapsed + (30 if elapsed < 180 else 90 if elapsed < 1200 else 240)
        time.sleep(10)
    return None


def guest_checks(image, answers, key, windows):
    with step("windows:create") as d:
        port = ec.free_port()
        folder = ec.WORK / "vms" / windows.id
        d["create"] = roomy("vm", "create", "--name", windows.id, "--in", ec.WORK / "vms", "--os", windows.id,
                            "--cpus", 4, "--memory", 8192, "--disk", windows.disk_gb, "--iso", image,
                            "--forward", f"{port}:22")
        expect(d, d["create"]["rc"] == 0, "the VM could not be created")
        if d["create"]["rc"] != 0:
            return
        ec.VMS.append(folder)
        d["config"] = (folder / "roomy.toml").read_text()
        d["folder"] = sorted(p.name for p in folder.iterdir())
        for flag, feature in ((("--gpu", "on"), "GPU acceleration"), (("--share", f"lab={ec.WORK}"), "shared folders")):
            refused = roomy("vm", "set", folder, *flag)
            d[f"refused {feature}"] = refused["err"]
            expect(d, refused["rc"] != 0 and f"a {windows.label} guest cannot use {feature}" in refused["err"],
                   f"{feature} was not refused for a {windows.label} guest")
        to_linux = roomy("vm", "set", folder, "--os", "linux")
        d["refused change of system"] = to_linux["err"]
        expect(d, to_linux["rc"] != 0, "a Windows VM could be marked as Linux")
        for target in (windows.other, windows.id):
            changed = roomy("vm", "set", folder, "--os", target)
            d[f"changed to {target}"] = changed["err"] or changed["out"]
            expect(d, changed["rc"] == 0, f"the VM could not be changed to {target}")
        d["config_after_os_changes"] = (folder / "roomy.toml").read_text()
        expect(d, d["config_after_os_changes"] == d["config"],
               "changing the guest system and back changed the VM's settings")
    if not last_step_ok():
        return
    # Read by the VM's supervisor, whoever starts it: the window now, this script after a shutdown.
    os.environ["ROOMY_QEMU_ARGS"] = (f"-blockdev driver=raw,node-name=answers,read-only=on,file.driver=file,file.filename={answers} "
                                     "-device ide-cd,drive=answers,bus=ide.2")
    guest = Guest(folder, port, key, user=USER)
    window = gc.Window("windows", vm=folder, seconds=4 * 3600)
    try:
        with step("windows:installs") as d:
            d["first_frame_after_s"] = window.wait("the first picture", lambda v: v.get("frames_drawn", 0) > 0, timeout=120)
            expect(d, d["first_frame_after_s"] is not None, "the guest's screen never appeared in the window")
            d["installed_after_s"] = wait_for_installation(window, guest, folder, d)
            d["qemu_log"] = sh(["tail", "-n", "25", str(folder / "logs" / "qemu.log")])["out"]
            d["tpm_log"] = sh(["tail", "-n", "15", str(folder / "logs" / "tpm.log")])["out"]
            d["tpm_files"] = sorted(p.name for p in (folder / "tpm").iterdir()) if (folder / "tpm").is_dir() else None
            d["status_cli"] = guest.status()
            sizes = [entry["disk_mb"] for entry in d["progress"]]
            # Nothing is written to the disk unless Windows' setup started from the disc, which takes a key
            # press at its prompt: roomy's own, as nobody touches the window.
            expect(d, bool(sizes) and max(sizes) > 1024,
                   "Windows' setup never wrote to the disk. See the install-*.png pictures for where it stopped")
            expect(d, d["installed_after_s"] is not None,
                   "Windows did not answer over SSH: it did not install, or did not reach the network. See the last install-*.png")
            window.shot("1-installed")
        if not last_step_ok():
            return
        time.sleep(20)

        with step("windows:what-it-found") as d:
            d["first_logon_log"] = guest.read(r"C:\roomy-lab.log")[-3000:]
            d["system"] = guest.ps("Get-CimInstance Win32_OperatingSystem | Format-List Caption,Version,BuildNumber,LastBootUpTime\n"
                                   "Get-CimInstance Win32_ComputerSystem | Format-List HypervisorPresent,NumberOfLogicalProcessors,TotalPhysicalMemory\n"
                                   "Get-TimeZone | Format-List Id")
            d["product"] = guest.ps("Get-ItemProperty 'HKLM:\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion' | "
                                    "Format-List ProductName,DisplayVersion,CurrentBuild,UBR")
            found = re.search(r"CurrentBuild\s*:\s*(\d+)", d["product"])
            d["build"] = int(found.group(1)) if found else None
            low, high = windows.build_range
            expect(d, d["build"] is not None and low <= d["build"] < high,
                   f"{windows.label} reported build {d['build']}, which is outside {low} to {high}")
            d["tpm"] = guest.ps("Get-Tpm | Format-List TpmPresent,TpmReady,TpmEnabled,TpmActivated,ManufacturerIdTxt,ManufacturerVersion")
            d["secure_boot"] = guest.ps("Confirm-SecureBootUEFI")
            d["disks"] = guest.ps("Get-PhysicalDisk | Format-Table -AutoSize FriendlyName,BusType,MediaType,Size")
            d["network"] = guest.ps("Get-NetAdapter | Format-Table -AutoSize Name,InterfaceDescription,Status,LinkSpeed,DriverVersion")
            d["display"] = guest.ps("Get-CimInstance Win32_VideoController | Format-List Name,CurrentHorizontalResolution,CurrentVerticalResolution,DriverVersion")
            d["sound_devices"] = guest.ps("Get-CimInstance Win32_SoundDevice | Format-Table -AutoSize Name,Status")
            d["without_driver"] = guest.ps("Get-PnpDevice -PresentOnly | Where-Object Status -ne 'OK' | "
                                           "Format-Table -AutoSize Class,FriendlyName,Status,Problem,InstanceId")
            d["clock_lag_s"] = guest.clock_lag()
            d["picture_size"] = window.vm().get("picture_size")
            expect(d, re.search(r"TpmPresent\s*:\s*True", d["tpm"]), "Windows found no security chip (TPM)")
            expect(d, "Up" in d["network"], "Windows has no working network card")
            expect(d, not window.vm().get("problems"), "the window reported display problems")

        with step("windows:keyboard-and-pointer") as d:
            # After the first sign-in Edge and the Start menu are open over the desktop.
            guest.ps("Stop-Process -Name msedge, SearchHost, SearchUI, StartMenuExperienceHost -Force -ErrorAction SilentlyContinue")
            # A box to type into, over the whole screen and above every other window. Clicking in it gives it the
            # keyboard, and it notes what reaches it. It takes a while to come up.
            d["task"] = guest.on_desktop("typed", TYPING_BOX)
            for _ in range(20):
                if "shown" in guest.read(r"C:\lab\box.txt"):
                    break
                time.sleep(1)
            d["watch"] = guest.on_desktop("pointer", "Add-Type -AssemblyName System.Windows.Forms\n$end = (Get-Date).AddSeconds(16)\n$seen = @()\n"
                                          "while ((Get-Date) -lt $end) { $p = [System.Windows.Forms.Cursor]::Position\n"
                                          "$seen += \"$($p.X) $($p.Y)\"\nStart-Sleep -Milliseconds 30 }\n"
                                          "$seen | Set-Content C:\\lab\\pointer.txt")
            time.sleep(5)
            places = []
            # Windows 10 opens its Start menu and a "Networks" panel by itself. The first click, between the two,
            # only closes them. The second one reaches the box.
            for across, down, click in ((0.25, 0.75, ""), (0.62, 0.5, " click"), (0.62, 0.5, " click")):
                d[f"obeyed_{across}"] = window.tell("pointer", f"{across} {down}{click}")
                time.sleep(1.2)
                places.append({"asked": [across, down], "guest_pixel": gc.shows(window).get("pointed_at")})
            d["typed"] = window.type("roomylab")
            d["shot"] = window.shot("2-typed")
            window.type("\n")
            time.sleep(13)  # until the pointer's watcher and the box in the guest have finished
            d["places"], d["absolute"] = places, gc.shows(window).get("pointer_absolute")
            seen = [line.split() for line in guest.read(r"C:\lab\pointer.txt").splitlines() if re.match(r"\d+ \d+$", line.strip())]
            d["seen"] = sorted({" ".join(entry) for entry in seen})[:12]
            d["box"], d["typed_file"] = guest.read(r"C:\lab\box.txt"), guest.read(r"C:\lab\typed.txt")
            guest.ps("schtasks /end /tn roomy-typed")
            if in_view(window, d):
                for place in places:
                    wanted = place["guest_pixel"]
                    expect(d, wanted and any(abs(int(x) - wanted[0]) <= 8 and abs(int(y) - wanted[1]) <= 8 for x, y in seen),
                           f"Windows never saw the pointer at {wanted}. It saw {d['seen']}")
                expect(d, "click Left" in d["box"], "the click did not arrive in Windows")
                expect(d, d["typed_file"].strip() == "roomylab", "text typed in the window did not arrive in Windows as typed. See 2-typed-vm.png")

        with step("windows:helpers") as d:
            address = gc.shows(window).get("install_helpers")
            d["address"] = address
            expect(d, bool(address) and address.startswith("https://"), "the window shows no address to get the helpers from")
            if address:
                d["download"] = guest.ps(f"curl.exe -fL --retry 3 -sS -o C:\\lab\\guest-tools.exe '{address}'; "
                                         "(Get-Item C:\\lab\\guest-tools.exe).Length", timeout=900)
                d["install"] = guest.ps("$run = Start-Process -Wait -PassThru C:\\lab\\guest-tools.exe -ArgumentList '/install','/quiet','/norestart'\n"
                                        "\"exit code $($run.ExitCode)\"", timeout=1200)
                # 3010: installed, and Windows wants a restart.
                expect(d, re.search(r"exit code (0|3010)\b", d["install"]), "the helpers' installer failed in Windows")
            d["services"] = guest.ps("Get-Service | Where-Object { $_.Name -match 'QEMU|spice|vdservice|VirtioFs|VioGpu' -or $_.DisplayName -match 'spice' } | "
                                     "Format-Table -AutoSize Name,Status,StartType")
            d["noticed_after_s"] = window.wait("the guest agent", lambda v: (v.get("shows") or {}).get("guest_agent"), timeout=180)
            expect(d, d["noticed_after_s"] is not None, "the window did not notice the guest's agent")

        with step("windows:restart") as d:
            before = guest.booted_at()
            d["restart"] = roomy("vm", "restart", folder)
            expect(d, d["restart"]["rc"] == 0, "roomy could not ask Windows to restart")
            time.sleep(25)
            try:
                d["ssh_after_s"] = guest.wait_ssh(timeout=600)
            except TimeoutError as e:
                d["ssh"] = str(e)
            time.sleep(30)  # the desktop and its helpers start after the SSH service
            d["booted"] = [before, guest.booted_at()]
            d["display"] = guest.ps("Get-CimInstance Win32_VideoController | Format-List Name,CurrentHorizontalResolution,CurrentVerticalResolution,DriverVersion")
            d["without_driver"] = guest.ps("Get-PnpDevice -PresentOnly | Where-Object Status -ne 'OK' | Format-Table -AutoSize Class,FriendlyName,Status,Problem")
            d["services"] = guest.ps("Get-Service | Where-Object { $_.Name -match 'QEMU|spice|vdservice|VirtioFs|VioGpu' -or $_.DisplayName -match 'spice' } | Format-Table -AutoSize Name,DisplayName,Status,StartType")
            d["agent_noticed_after_s"] = window.wait("the guest agent", lambda v: (v.get("shows") or {}).get("guest_agent"), timeout=120)
            d["picture_size"] = window.vm().get("picture_size")
            d["shot"] = window.shot("3-restarted")
            expect(d, d["booted"][0] and d["booted"][1] and d["booted"][0] != d["booted"][1],
                   "Windows did not restart when roomy asked it to")

        with step("windows:clock-after-pause") as d:
            d["lag_before_s"] = guest.clock_lag()
            d["pause"] = roomy("vm", "pause", folder)
            d["window_saw_paused_after_s"] = window.wait("paused", lambda v: v.get("state") == "paused", timeout=15)
            time.sleep(20)
            d["resume"] = roomy("vm", "resume", folder)
            window.wait("running", lambda v: v.get("state") == "running", timeout=15)
            time.sleep(3)
            d["lag_after_s"] = guest.clock_lag()
            expect(d, d["window_saw_paused_after_s"] is not None, "the window did not show the VM as paused")
            expect(d, "Note:" not in d["resume"]["out"], "roomy could not set the guest's clock after the pause")
            expect(d, d["lag_after_s"] is not None and abs(d["lag_after_s"]) < 4,
                   f"the guest's clock is {d['lag_after_s']} s behind after a 20 s pause. The agent should have set it")

        with step("windows:suspend-and-continue") as d:
            before = guest.booted_at()
            d["suspend"] = roomy("vm", "suspend", folder, timeout=900)
            d["window_saw_suspended_after_s"] = window.wait("suspended", lambda v: v.get("state") == "suspended", timeout=60)
            frames_before = window.vm().get("frames_drawn", 0) if d["window_saw_suspended_after_s"] is not None else None
            saved = sh(["du", "-sm", str(folder / "state")])["out"]
            d["saved_state_mb"] = saved.split()[0] if saved.split() else ""
            time.sleep(15)
            d["start"] = roomy("vm", "start", folder)
            d["window_saw_running_after_s"] = window.wait("running", lambda v: v.get("state") == "running", timeout=90)
            if frames_before is not None:
                d["new_picture_after_s"] = window.wait("a new picture", lambda v: v.get("frames_drawn", 0) > frames_before, timeout=30)
            else:
                d["new_picture_after_s"] = None
            try:
                d["ssh_after_s"] = guest.wait_ssh(timeout=120)
            except TimeoutError as e:
                d["ssh"] = str(e)
            d["booted"] = [before, guest.booted_at()]
            d["tpm_after"] = guest.ps("Get-Tpm | Format-List TpmPresent,TpmReady")
            time.sleep(2)
            d["lag_after_s"] = guest.clock_lag()
            d["shot"] = window.shot("4-continued")
            d["logs"] = sh(["tail", "-n", "8", str(folder / "logs" / "tpm.log"), str(folder / "logs" / "qemu.log"),
                            str(folder / "logs" / "supervisor.log")])["out"][-3000:]
            if in_view(window, d):
                expect(d, d["new_picture_after_s"] is not None, "the screen did not come back after continuing")
            expect(d, d["suspend"]["rc"] == 0 and d["window_saw_suspended_after_s"] is not None, f"the VM could not be suspended: {d['suspend']['err']}")
            expect(d, d["start"]["rc"] == 0, f"the suspended VM could not be continued: {d['start']['err']}")
            expect(d, d["booted"][0] and d["booted"][1] and d["booted"][0] == d["booted"][1],
                   "Windows did not carry on where it was suspended")
            expect(d, re.search(r"TpmReady\s*:\s*True", d["tpm_after"]), "the security chip (TPM) did not survive the suspend")
            expect(d, d["lag_after_s"] is not None and abs(d["lag_after_s"]) < 4,
                   f"the guest's clock is {d['lag_after_s']} s behind after being suspended for 15 s")

        with step("windows:clipboard") as d:
            stamp = ec.TS.replace("-", "")
            to_guest, from_guest = f"roomy-to-guest-{stamp}", f"roomy-from-guest-{stamp}"
            d["helper"] = guest.ps("Get-Process vdagent,vdservice -ErrorAction SilentlyContinue | Format-Table -AutoSize Name,Id,SessionId")
            d["offered"] = window.tell("clipboard", to_guest)
            time.sleep(2)
            guest.on_desktop("paste", "Get-Clipboard | Set-Content C:\\lab\\pasted.txt")
            time.sleep(6)
            d["pasted_in_guest"] = guest.read(r"C:\lab\pasted.txt")
            expect(d, d["pasted_in_guest"].strip() == to_guest, "text offered by this computer could not be pasted in Windows")
            # Two lines: Windows ends lines its own way, and this computer should get them in its own.
            guest.on_desktop("copy", f"Set-Clipboard \"{from_guest}`r`nsecond line\"")
            from_guest += "\nsecond line"
            d["arrived_after_s"] = window.wait("the guest's copy", lambda v: (v.get("shows") or {}).get("guest_copied") == from_guest, timeout=20)
            d["window_got"] = gc.shows(window).get("guest_copied")
            d["problems"] = window.vm().get("problems")
            expect(d, d["arrived_after_s"] is not None, "text copied in Windows did not arrive on this computer")

        with step("windows:sound") as d:
            before = gc.shows(window).get("sound")
            d["played"] = guest.on_desktop("sound", "(New-Object Media.SoundPlayer 'C:\\Windows\\Media\\tada.wav').PlaySync()")
            time.sleep(8)
            after = gc.shows(window).get("sound")
            d["sound_before"], d["sound_after"] = before, after
            expect(d, before is not None, "the window has no sound support (is libpulse installed in the box?)")
            expect(d, after is not None, "the window stopped reporting sound during the check")
            if before and after:
                expect(d, after["received"] > before["received"], "no sound arrived from Windows")

        with step("windows:dialogs") as d:
            in_view(window, d)
            for action, shot in (("settings", "5-settings"), ("guest-setup", "6-guest-setup")):
                d[f"{action}_opened"] = window.tell("action", action)
                time.sleep(2)
                d[f"{action}_shot"] = window.shot(shot)
                d[f"{action}_closed"] = window.tell("action", "close-dialog")
                time.sleep(0.7)
                expect(d, d[f"{action}_opened"] and d[f"{action}_shot"], f"the {action} dialog could not be opened and pictured")
            expect(d, window.alive(), "the window did not survive opening its dialogs")

        # Not offered for Windows yet. This only finds out whether it could be: nothing here counts as a failure of roomy.
        with step("look:screen-following-the-window") as d:
            d["before"] = {"picture_size": window.vm().get("picture_size"), "window_size": window.vm().get("window_size")}
            d["download"] = guest.ps(f"curl.exe -fL --retry 3 -sS -o C:\\lab\\drivers.msi '{DRIVERS}'; (Get-Item C:\\lab\\drivers.msi).Length", timeout=600)
            d["install"] = guest.ps("$run = Start-Process -Wait -PassThru msiexec -ArgumentList '/i','C:\\lab\\drivers.msi','/qn','/norestart','ADDLOCAL=ALL','/l*','C:\\lab\\drivers-msi.log'\n"
                                    "\"exit code $($run.ExitCode)\"", timeout=900)
            d["install_log"] = guest.ps("Select-String -Path C:\\lab\\drivers-msi.log -Pattern 'error|return value 3|already' | "
                                        "Select-Object -Last 12 | ForEach-Object { $_.Line }")[-2500:]
            d["service"] = guest.ps("Get-Service VioGpuSrv | Format-List Name,Status,StartType; Get-Process vgpusrv,viogpuap -ErrorAction SilentlyContinue | "
                                    "Format-Table -AutoSize Name,Id,SessionId")
            d["restart"] = roomy("vm", "restart", folder)
            time.sleep(25)
            try:
                d["ssh_after_s"] = guest.wait_ssh(timeout=600)
            except TimeoutError as e:
                d["ssh"] = str(e)
            time.sleep(45)
            d["service_after_restart"] = guest.ps("Get-Service VioGpuSrv | Format-List Name,Status,StartType; "
                                                  "Get-Process vgpusrv,viogpuap -ErrorAction SilentlyContinue | Format-Table -AutoSize Name,Id,SessionId")
            d["display"] = guest.ps("Get-CimInstance Win32_VideoController | Format-List Name,CurrentHorizontalResolution,CurrentVerticalResolution")
            d["after"] = {"picture_size": window.vm().get("picture_size"), "window_size": window.vm().get("window_size")}
            d["followed"] = d["after"]["picture_size"] != d["before"]["picture_size"]
            d["shot"] = window.shot("7-screen-size")

        with step("windows:shutdown") as d:
            d["shutdown"] = roomy("vm", "shutdown", folder)
            d["window_saw_off_after_s"] = window.wait("off", lambda v: v.get("state") == "off", timeout=240)
            expect(d, d["window_saw_off_after_s"] is not None, "Windows did not shut down when asked to")
        if not last_step_ok():
            return

        with step("look:shared-folder") as d:
            shared = ec.WORK / "shared"
            shared.mkdir()
            (shared / "from-host.txt").write_text("roomy lab, from this computer\n")
            # Put straight into the VM's file: roomy itself refuses a shared folder for a Windows guest.
            with open(folder / "roomy.toml", "a") as config:
                config.write(f'\n[[shared_folders]]\nname = "lab"\npath = "{shared}"\n')
            d["start"] = roomy("vm", "start", folder)
            try:
                d["ssh_after_s"] = guest.wait_ssh(timeout=600)
            except TimeoutError as e:
                d["ssh"] = str(e)
            d["device"] = guest.ps("Get-PnpDevice -PresentOnly | Where-Object FriendlyName -match 'VirtIO FS' | Format-Table -AutoSize FriendlyName,Status")
            d["winfsp"] = guest.ps(f"curl.exe -fL --retry 3 -sS -o C:\\lab\\winfsp.msi '{WINFSP}'\n"
                                   f"if ((Get-FileHash C:\\lab\\winfsp.msi -Algorithm SHA256).Hash -ne '{WINFSP_SHA256}') {{ 'checksum mismatch'; return }}\n"
                                   "$run = Start-Process -Wait -PassThru msiexec -ArgumentList '/i','C:\\lab\\winfsp.msi','/qn','/norestart'\n"
                                   "\"exit code $($run.ExitCode)\"", timeout=900)
            d["service"] = guest.ps("sc.exe config VirtioFsSvc start=auto; sc.exe start VirtioFsSvc; Start-Sleep 10; "
                                    "Get-Service VirtioFsSvc | Format-List Name,Status,StartType")
            d["drives"] = guest.ps("Get-CimInstance Win32_LogicalDisk | Format-Table -AutoSize DeviceID,VolumeName,FileSystem,Size")
            d["read"] = guest.ps("Get-Content Z:\\from-host.txt; Set-Content Z:\\from-guest.txt 'roomy lab, from Windows'; Get-ChildItem Z:\\ | Format-Table -AutoSize Name,Length")
            d["written_here"] = guest_wrote(shared, "from-guest.txt", b"roomy lab, from Windows")
            d["works"] = "from this computer" in d["read"] and d["written_here"]
            d["shutdown"] = roomy("vm", "shutdown", folder)
            d["off_after_s"] = window.wait("off", lambda v: v.get("state") == "off", timeout=240)
    finally:
        with step("windows:window-exit") as d:
            window.shot("9-at-the-end")
            d["window"] = window.stop()
            expect(d, d["window"]["exit_status"] == 0, "the window did not exit cleanly")
            expect(d, not d["window"]["gtk_complaints"], "the window toolkit printed warnings. See windows-window.log")
        roomy("vm", "force-off", folder, timeout=20)


def main():
    windows = choose(sys.argv[1:])
    ec.start_run(windows.id)
    status = 1
    try:
        if os.environ.get("ROOMY_LAB_SKIP_BUILD") == "1" or gc.build():  # set for dry runs of this script itself
            with step("doctor") as d:
                r = roomy("doctor", "--report-file", ec.OUT / "doctor.txt")
                d["rc"] = r["rc"]
                d["windows"] = [line for line in (ec.OUT / "doctor.txt").read_text().splitlines() if "Windows" in line]
                expect(d, r["rc"] == 0, "roomy doctor reports problems. See doctor.txt (just lab-gui quick sets the box up)")
                expect(d, any("Windows guests: a security chip (TPM 2.0) works" in line for line in d["windows"]),
                       "roomy doctor does not say Windows guests work here. See doctor.txt (the box needs swtpm: pacman -S swtpm)")
            if last_step_ok():
                window_pictures(windows)
                with step("prepare") as d:
                    missing = [tool for tool in ("xorriso", "ssh", "ssh-keygen", "curl") if not shutil.which(tool)]
                    if missing:
                        raise RuntimeError(f"{', '.join(missing)} not found here: run this inside the lab box (distrobox enter roomy-lab)")
                    d["free_gb"] = shutil.disk_usage(ec.DATA).free >> 30
                    if d["free_gb"] < windows.free_gb:
                        raise RuntimeError(f"{d['free_gb']} GB are free under {ec.DATA}. "
                                           f"This run needs about {windows.free_gb}")
                    image = installation_image(d, windows)
                    key, key_pub = ec.new_key(ec.WORK)
                    answers = answers_disc(key_pub)
                if last_step_ok():
                    guest_checks(image, answers, key, windows)
    except KeyboardInterrupt:
        log("interrupted")
        ec.REPORT["interrupted"] = True
    finally:
        pictures = sorted(str(p.relative_to(ec.OUT)) for p in ec.OUT.glob("*/*.png"))
        status = ec.finish_run(f"Roomy {windows.label} guest check {ec.TS}", stop=gc.stop_windows,
                               extra_lines=[f"pictures: {', '.join(pictures) or 'none'}"])
        remove_answers()
    return status


if __name__ == "__main__":
    sys.exit(main())
