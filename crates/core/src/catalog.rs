//! Guest systems roomy knows something about: what to call them, what to
//! install inside them so that every feature works, and which features a
//! system cannot offer whatever is installed.

use crate::{Result, err};

type Helper = (&'static str, &'static str);

const AGENT: Helper = ("qemu-guest-agent", "keeps the guest's clock right after Pause and Suspend");
const CLIPBOARD_AGENT: Helper =
    ("spice-vdagent", "copy and paste between the guest and this computer (needs a desktop in the guest)");

const DISK_GROWER: Helper = (
    "roomy-grow-disk",
    "lets the system use the new space by itself after its disk was made larger (not on encrypted disks or logical \
     volumes, or when another partition comes after the system's)",
);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    Linux,
    Bsd,
    Windows,
}

impl Family {
    pub const ALL: [Family; 3] = [Family::Linux, Family::Bsd, Family::Windows];

    pub fn label(self) -> &'static str {
        match self {
            Family::Linux => "Linux",
            Family::Bsd => "BSD",
            Family::Windows => "Windows",
        }
    }
}

/// Something roomy offers that only works when the guest system plays its part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feature {
    GpuAcceleration,
    Clipboard,
    SharedFolders,
    /// The guest's screen taking the size of the window it is shown in.
    ScreenResizing,
}

impl Feature {
    pub const ALL: [Feature; 4] =
        [Feature::GpuAcceleration, Feature::Clipboard, Feature::SharedFolders, Feature::ScreenResizing];

    pub fn name(self) -> &'static str {
        match self {
            Feature::GpuAcceleration => "GPU acceleration",
            Feature::Clipboard => "clipboard sharing",
            Feature::SharedFolders => "shared folders",
            Feature::ScreenResizing => "screen resizing",
        }
    }

    pub fn title(self) -> String {
        let mut letters = self.name().chars();
        letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
    }
}

/// How the helpers get into a guest: by a command to run in a terminal there, or as a program to download there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Install {
    Command(&'static str),
    Download(&'static str),
}

impl Install {
    pub fn text(self) -> &'static str {
        match self {
            Install::Command(text) | Install::Download(text) => text,
        }
    }
}

/// The least a system installs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub cpus: u32,
    pub memory_gb: u64,
    pub disk_gb: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuestSystem {
    /// Stored in the VM's settings.
    pub id: &'static str,
    /// Shown to the user.
    pub label: &'static str,
    pub family: Family,
    /// `None` when roomy does not know the system's package manager.
    pub install_helpers: Option<Install>,
    /// What gets installed, and what each is for.
    pub helpers: &'static [Helper],
    pub smallest: Option<Size>,
    /// What this system cannot do as a guest, each with the reason as a sentence about it.
    pub lacks: &'static [(Feature, &'static str)],
}

impl GuestSystem {
    pub fn offers(&self, feature: Feature) -> bool {
        self.why_not(feature).is_none()
    }

    pub fn why_not(&self, feature: Feature) -> Option<&'static str> {
        self.lacks.iter().find(|(lacking, _)| *lacking == feature).map(|(_, why)| *why)
    }

    pub fn require(&self, feature: Feature) -> Result<()> {
        match self.why_not(feature) {
            Some(why) => Err(err!("a {} guest cannot use {}: {why}", self.label, feature.name())),
            None => Ok(()),
        }
    }

    pub fn limits(&self) -> Option<String> {
        let names: Vec<&str> = self.lacks.iter().map(|(feature, _)| feature.name()).collect();
        (!names.is_empty()).then(|| format!("Not available in a {} guest: {}.", self.label, names.join(", ")))
    }

    pub fn needs(&self) -> Option<String> {
        self.smallest.map(|Size { cpus, memory_gb, disk_gb }| {
            let processors = if cpus == 1 { "processor" } else { "processors" };
            format!(
                "{} needs at least {cpus} {processors}, {memory_gb} GB of memory and a {disk_gb} GB disk.",
                self.label
            )
        })
    }

    /// What is left to do in the guest after its disk was made larger.
    pub fn after_growing_disk(&self) -> &'static str {
        match self.family {
            Family::Linux => {
                "The guest uses the new space by itself if the command in Guest Setup was run in it. Otherwise it still \
                 has to grow its partition and file system."
            }
            _ => "The guest still has to grow its partition and file system to use the new space.",
        }
    }

    /// A VM for Windows is built from other parts than one for any other system.
    pub fn is_windows(&self) -> bool {
        self.family == Family::Windows
    }
}

// A macro rather than only a constant, so that `concat!` can take it.
macro_rules! start_agent {
    () => {
        "sudo systemctl enable --now qemu-guest-agent"
    };
}
const START_AGENT: &str = start_agent!();

// One quoted argument rather than input from the terminal, so that it can be pasted into any shell.
macro_rules! install_disk_grower {
    () => {
        concat!("sudo sh -c '", include_str!("grow-disk.sh"), "'")
    };
}
/// For a Linux whose package manager roomy does not know. The others' commands contain it.
pub const INSTALL_DISK_GROWER: &str = install_disk_grower!();

macro_rules! linux {
    ($id:literal, $label:literal, $install:literal) => {
        GuestSystem {
            id: $id,
            label: $label,
            family: Family::Linux,
            install_helpers: Some(Install::Command(concat!(
                $install,
                " && ",
                start_agent!(),
                " && ",
                install_disk_grower!()
            ))),
            helpers: &[AGENT, CLIPBOARD_AGENT, DISK_GROWER],
            smallest: None,
            lacks: &[],
        }
    };
}

/// Any Linux roomy does not know by name; what an unknown identifier is taken for.
pub const LINUX: GuestSystem = GuestSystem {
    id: "linux",
    label: "Linux (other)",
    family: Family::Linux,
    install_helpers: None,
    helpers: &[AGENT, CLIPBOARD_AGENT, DISK_GROWER],
    smallest: None,
    lacks: &[],
};
pub const ARCH_LINUX: GuestSystem =
    linux!("archlinux", "Arch Linux", "sudo pacman -S --needed qemu-guest-agent spice-vdagent");
pub const DEBIAN: GuestSystem = linux!("debian", "Debian", "sudo apt install qemu-guest-agent spice-vdagent fdisk");
pub const FEDORA: GuestSystem =
    linux!("fedora", "Fedora", "sudo dnf install qemu-guest-agent spice-vdagent util-linux");
pub const OPENSUSE: GuestSystem =
    linux!("opensuse", "openSUSE", "sudo zypper install qemu-guest-agent spice-vdagent util-linux");
pub const UBUNTU: GuestSystem = linux!("ubuntu", "Ubuntu", "sudo apt install qemu-guest-agent spice-vdagent fdisk");

pub const FREEBSD: GuestSystem = GuestSystem {
    id: "freebsd",
    label: "FreeBSD",
    family: Family::Bsd,
    // `su`: FreeBSD comes without sudo.
    install_helpers: Some(Install::Command(
        "su -l root -c 'pkg install -y qemu-guest-agent && sysrc qemu_guest_agent_enable=YES && \
         sysrc -f /boot/loader.conf virtio_console_load=YES && kldload -n virtio_console && \
         service qemu-guest-agent start'",
    )),
    helpers: &[AGENT],
    smallest: None,
    lacks: &[
        (Feature::GpuAcceleration, "FreeBSD has no driver for a virtual machine's accelerated graphics"),
        (Feature::Clipboard, "FreeBSD has no version of the helper that carries the clipboard (spice-vdagent)"),
        (Feature::SharedFolders, "FreeBSD has no driver for them yet (virtiofs)"),
        (
            Feature::ScreenResizing,
            "The screen keeps the size the guest started with, and its picture is scaled to fit the window",
        ),
    ],
};

pub const WINDOWS: GuestSystem = GuestSystem {
    id: "windows",
    label: "Windows 11",
    family: Family::Windows,
    // The virtio-win project publishes no checksum for it, so roomy does not fetch it itself.
    install_helpers: Some(Install::Download(
        "https://fedorapeople.org/groups/virt/virtio-win/direct-downloads/stable-virtio/virtio-win-guest-tools.exe",
    )),
    helpers: &[
        ("QEMU guest agent", "keeps the guest's clock right after Pause and Suspend, and lets Restart work"),
        ("SPICE agent", "copy and paste between the guest and this computer"),
        ("Display driver", "more screen sizes to choose from in Windows' display settings"),
    ],
    smallest: Some(Size { cpus: 2, memory_gb: 4, disk_gb: 64 }),
    lacks: &[
        (Feature::GpuAcceleration, "Windows has no driver for a virtual machine's accelerated graphics"),
        (Feature::SharedFolders, "Windows' driver for them (virtiofs) is still a preview"),
        (
            Feature::ScreenResizing,
            "The screen keeps the size chosen in Windows' display settings, and its picture is scaled to fit the window",
        ),
    ],
};

pub const WINDOWS_10: GuestSystem = GuestSystem {
    id: "windows10",
    label: "Windows 10",
    smallest: Some(Size { cpus: 1, memory_gb: 2, disk_gb: 32 }),
    ..WINDOWS
};

pub const SYSTEMS: [GuestSystem; 9] =
    [LINUX, ARCH_LINUX, DEBIAN, FEDORA, OPENSUSE, UBUNTU, FREEBSD, WINDOWS, WINDOWS_10];

pub fn known(id: &str) -> Option<GuestSystem> {
    SYSTEMS.into_iter().find(|system| system.id == id)
}

/// For an identifier a user gave: an unknown one is an error naming those there are.
pub fn chosen(id: &str) -> Result<GuestSystem> {
    known(id).ok_or_else(|| err!("Roomy does not know a guest system called '{id}'; it knows: {}", ids()))
}

pub fn ids() -> String {
    SYSTEMS.map(|system| system.id).join(", ")
}

/// What to do inside a guest whose package manager roomy does not know.
pub fn generic_install_advice() -> String {
    format!(
        "Install the packages qemu-guest-agent and spice-vdagent with the guest's package manager, then run: {START_AGENT}"
    )
}

/// Where a shared folder is found inside the guest.
pub fn guest_path(share: &str) -> String {
    format!("/mnt/{share}")
}

/// The command that makes a shared folder appear inside the guest until it restarts, for a
/// guest that does not mount it by itself.
pub fn mount_command(share: &str) -> String {
    let path = guest_path(share);
    format!("sudo mkdir -p {path} && sudo mount -t virtiofs {share} {path}")
}

/// The line of a guest's table of mounts (fstab) that mounts a shared folder at every boot.
/// `nofail` keeps the guest booting when the folder cannot be mounted, and `x-gvfs-show` has
/// the guest's file manager list it among its places.
pub fn fstab_line(share: &str) -> String {
    format!("{share} {} virtiofs defaults,nofail,x-gvfs-show 0 0", guest_path(share))
}

/// The mounts of all shared folders named, as lines of a table of mounts.
pub fn fstab<'a>(shares: impl IntoIterator<Item = &'a str>) -> String {
    shares.into_iter().map(|share| fstab_line(share) + "\n").collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_systems_install_and_start_the_helpers_and_unknown_ones_fall_back() {
        assert_eq!(known("archlinux"), Some(ARCH_LINUX));
        let command = ARCH_LINUX.install_helpers.unwrap().text();
        assert!(command.starts_with("sudo pacman -S --needed qemu-guest-agent spice-vdagent"), "{command}");
        assert!(command.contains(START_AGENT) && command.ends_with(INSTALL_DISK_GROWER), "{command}");
        assert_eq!(known("plan9"), None);
        assert_eq!(
            chosen("plan9").unwrap_err().message(),
            "Roomy does not know a guest system called 'plan9'; it knows: linux, archlinux, debian, fedora, \
             opensuse, ubuntu, freebsd, windows, windows10"
        );
        assert_eq!(LINUX.install_helpers, None);
        assert!(generic_install_advice().contains("spice-vdagent"));
        for system in SYSTEMS {
            match system.family {
                Family::Linux if system.id == LINUX.id => assert_eq!(system.install_helpers, None),
                Family::Linux | Family::Bsd => {
                    let Some(Install::Command(command)) = system.install_helpers else {
                        panic!("{} should install its helpers with a command", system.label);
                    };
                    assert!(system.helpers.iter().all(|(package, _)| command.contains(package)), "{command}");
                }
                Family::Windows => {
                    let Some(Install::Download(address)) = system.install_helpers else {
                        panic!("{} should download its helpers", system.label);
                    };
                    assert!(address.starts_with("https://"), "{address}");
                }
            }
        }
    }

    #[test]
    fn the_disk_grower_can_be_pasted_as_one_quoted_argument() {
        assert_eq!(INSTALL_DISK_GROWER.matches('\'').count(), 2);
        let parsed =
            std::process::Command::new("sh").args(["-n", "-c", FEDORA.install_helpers.unwrap().text()]).status();
        assert!(parsed.unwrap().success());
        let argument = INSTALL_DISK_GROWER
            .strip_prefix("sudo sh -c '")
            .and_then(|rest| rest.strip_suffix('\''))
            .expect("the grower is one single-quoted argument to `sh -c`");
        assert_eq!(argument, include_str!("grow-disk.sh"), "the argument is the grower script unchanged");
        let inner = std::process::Command::new("sh").args(["-n", "-c", argument]).status();
        assert!(inner.unwrap().success(), "the grower script is valid shell");
    }

    #[test]
    fn disk_growth_advice_says_when_the_guest_helps_itself() {
        assert!(
            FEDORA.after_growing_disk().contains("by itself") && !WINDOWS.after_growing_disk().contains("by itself")
        );
    }

    #[test]
    fn a_linux_guest_offers_everything_and_a_freebsd_guest_says_what_it_cannot_do() {
        assert_eq!((FEDORA.family, FEDORA.limits()), (Family::Linux, None));
        assert_eq!(FEDORA.helpers.len(), 3);
        assert!(FEDORA.require(Feature::SharedFolders).is_ok());

        assert_eq!(FREEBSD.family, Family::Bsd);
        assert_eq!(
            FREEBSD.limits().unwrap(),
            "Not available in a FreeBSD guest: GPU acceleration, clipboard sharing, shared folders, screen resizing."
        );
        assert_eq!(
            FREEBSD.require(Feature::SharedFolders).unwrap_err().message(),
            "a FreeBSD guest cannot use shared folders: FreeBSD has no driver for them yet (virtiofs)"
        );
        assert_eq!(Feature::Clipboard.title(), "Clipboard sharing");
        assert_eq!(FREEBSD.helpers, [AGENT]);
        assert!(!FREEBSD.install_helpers.unwrap().text().contains("spice-vdagent"));
    }

    #[test]
    fn a_windows_guest_gets_its_helpers_from_a_download_and_says_what_it_needs() {
        assert!(WINDOWS.is_windows() && !FREEBSD.is_windows());
        assert_eq!((WINDOWS.id, WINDOWS.label), ("windows", "Windows 11"));
        assert!(matches!(WINDOWS.install_helpers, Some(Install::Download(address)) if address.starts_with("https://")));
        assert_eq!(
            WINDOWS.limits().unwrap(),
            "Not available in a Windows 11 guest: GPU acceleration, shared folders, screen resizing."
        );
        assert!(WINDOWS.offers(Feature::Clipboard));
        assert_eq!(
            WINDOWS.needs().unwrap(),
            "Windows 11 needs at least 2 processors, 4 GB of memory and a 64 GB disk."
        );
        assert_eq!(FEDORA.needs(), None);

        assert!(WINDOWS_10.is_windows());
        assert_eq!((WINDOWS_10.id, WINDOWS_10.label), ("windows10", "Windows 10"));
        assert_eq!(
            WINDOWS_10.limits().unwrap(),
            "Not available in a Windows 10 guest: GPU acceleration, shared folders, screen resizing."
        );
        assert_eq!((WINDOWS_10.helpers, WINDOWS_10.lacks), (WINDOWS.helpers, WINDOWS.lacks));
        assert_eq!(WINDOWS_10.install_helpers, WINDOWS.install_helpers);
        assert_eq!(
            WINDOWS_10.needs().unwrap(),
            "Windows 10 needs at least 1 processor, 2 GB of memory and a 32 GB disk."
        );
        assert_eq!(known("windows10"), Some(WINDOWS_10));
    }

    #[test]
    fn shared_folders_mount_under_mnt_by_their_name() {
        assert_eq!(mount_command("docs"), "sudo mkdir -p /mnt/docs && sudo mount -t virtiofs docs /mnt/docs");
        assert_eq!(fstab_line("docs"), "docs /mnt/docs virtiofs defaults,nofail,x-gvfs-show 0 0");
        assert_eq!(
            fstab(["docs", "music"]),
            "docs /mnt/docs virtiofs defaults,nofail,x-gvfs-show 0 0\nmusic /mnt/music virtiofs defaults,nofail,x-gvfs-show 0 0\n"
        );
    }
}
