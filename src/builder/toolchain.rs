//! Where the build tools come from: the host (`HostToolchain`). A packed toolchain downloaded into the cache
//! (Longshot's model) can sit behind the same trait later without changing the builder.
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

pub trait Toolchain: Send + Sync {
    /// Tools setup.sh needs that this toolchain cannot provide.
    fn missing(&self) -> Vec<String>;
    /// Environment for script calls (`PATH` additions, `RUSTUP_HOME`…).
    fn env(&self) -> Vec<(OsString, OsString)>;
}

/// What upstream setup.sh's `step_tools` checks, in its order, then the compilers Mesa needs. `wine` is not here: the
/// launcher always has a Proton. tests/distros builds Mesa on Arch and Fedora with exactly what this asks for, so a
/// change upstream fails there.
pub const SETUP_TOOLS: &[&str] = &[
    "git",
    "curl",
    "unzip",
    "tar",
    "xz",
    "python3",
    "pkg-config",
    "ninja",
    "glslangValidator",
    "clang-cl",
    "lld-link",
    "llvm-lib",
    "x86_64-w64-mingw32-gcc",
    "x86_64-w64-mingw32-g++",
    "x86_64-w64-mingw32-strip",
    "widl",
    "cargo",
    "rustup",
    "make",
    "flex",
    "bison",
    "systemd-run",
    "unshare",
    "cc",
    "c++",
];

/// The pkg-config modules (with versions, as `pkg-config --exists` takes them) upstream `setup.sh` checks before its
/// Mesa step, in its order, then two Mesa needs that it does not check (zlib; wayland-scanner, which comes with
/// wayland's development package). Mesa fetches expat itself and never asks for the Vulkan loader.
const MESA_MODULES: &[&str] = &[
    "libdrm >= 2.4.133",
    "libdrm_amdgpu >= 2.4.133",
    "xcb",
    "xcb-randr",
    "x11-xcb",
    "xcb-dri3 >= 1.13",
    "xcb-present >= 1.13",
    "xcb-shm",
    "xcb-sync",
    "xshmfence >= 1.1",
    "xcb-xfixes",
    "xrandr >= 1.3",
    "wayland-client >= 1.18",
    "wayland-server >= 1.18",
    "wayland-protocols >= 1.49",
    "zlib",
    "wayland-scanner",
];

/// Where rustup puts `rustup` and `cargo` for the user (Fedora's `rustup-init`, or rustup's own installer). A desktop
/// session's PATH often lacks it, because rustup only adds it to shell startup files.
fn cargo_bin() -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("HOME")?).join(".cargo/bin");
    dir.is_dir().then_some(dir)
}

/// `path` with `first` in front: the build then uses rustup's cargo (the toolchain upstream's rust-toolchain.toml
/// pins) even beside a distribution's own Rust. Only the launcher's own processes get this PATH.
fn with_dir(path: Option<OsString>, first: Option<PathBuf>) -> Option<OsString> {
    let Some(first) = first else { return path };
    let mut dirs: Vec<PathBuf> = path
        .as_deref()
        .map(|p| std::env::split_paths(p).collect())
        .unwrap_or_default();
    dirs.retain(|dir| dir != &first);
    dirs.insert(0, first);
    std::env::join_paths(dirs).ok()
}

/// How a missing requirement reads to the player: a tool by its command, a library by its pkg-config name.
pub fn display_name(missing: &str) -> String {
    match missing.strip_prefix("pkg-config:") {
        Some(module) => crate::i18n::tf(
            "{module} (library for building Mesa)",
            &[("module", module)],
        ),
        None => missing.to_owned(),
    }
}

/// The host's own tools, found on `PATH`.
pub struct HostToolchain {
    pub path: Option<OsString>,
}

impl HostToolchain {
    pub fn from_env() -> Self {
        Self {
            path: with_dir(std::env::var_os("PATH"), cargo_bin()),
        }
    }

    fn find(&self, tool: &str) -> Option<PathBuf> {
        let path = self.path.as_ref()?;
        std::env::split_paths(path)
            .map(|dir| dir.join(tool))
            .find(|p| is_executable(p))
    }
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

impl Toolchain for HostToolchain {
    fn missing(&self) -> Vec<String> {
        let mut missing: Vec<String> = SETUP_TOOLS
            .iter()
            .filter(|t| self.find(t).is_none())
            .map(|t| t.to_string())
            .collect();
        if self.find("pkg-config").is_none() {
            // Without pkg-config (in SETUP_TOOLS) nothing can be checked: ask for every library too, so one install
            // brings them all (packages already there are skipped).
            missing.extend(MESA_MODULES.iter().map(|m| format!("pkg-config:{m}")));
        } else {
            for module in MESA_MODULES {
                let mut probe = Command::new("pkg-config");
                probe
                    .args(["--exists", module])
                    .env("PATH", self.path.as_deref().unwrap_or_default());
                let found = crate::fsx::spawn_retrying(&mut probe)
                    .and_then(|mut child| child.wait())
                    .is_ok_and(|status| status.success());
                if !found {
                    missing.push(format!("pkg-config:{module}"));
                }
            }
        }
        missing
    }

    /// The PATH the tools were found on (with the user's `~/.cargo/bin`), so setup.sh finds them too.
    fn env(&self) -> Vec<(OsString, OsString)> {
        self.path
            .clone()
            .map(|path| vec![("PATH".into(), path)])
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageManager {
    Pacman,
    Dnf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallPlan {
    pub manager: PackageManager,
    pub packages: Vec<String>,
    /// To run as the user once the packages are in (Fedora's rustup package only brings `rustup-init`).
    pub then: Option<Vec<String>>,
    /// What the player has to do themselves (English source text, translated where shown): rustup beside a
    /// distribution's own Rust, which the launcher never touches.
    pub note: Option<&'static str>,
}

/// Arch's `rust` package is installed without rustup.
pub const NOTE_ARCH_RUST: &str = "Arch's rust package is installed, so the launcher leaves your Rust alone. Upstream builds with rustup, which replaces it: run sudo pacman -S rustup yourself when you are ready.";
/// Fedora's `cargo` is installed without rustup.
pub const NOTE_FEDORA_RUST: &str = "Fedora's Rust is installed, so the launcher leaves it alone. Upstream builds with rustup: run sudo dnf install rustup, then rustup-init -y --no-modify-path as your user. It changes neither your shell nor Fedora's Rust.";

/// Sets up rustup for the user when only its installer is there (Fedora): `rustup` and `cargo` go to `~/.cargo/bin`,
/// shell files are left alone, and the toolchain is the one upstream's rust-toolchain.toml names, installed by rustup
/// when the build first asks for it.
pub const RUSTUP_INIT: &[&str] = &[
    "rustup-init",
    "-y",
    "--no-modify-path",
    "--default-toolchain",
    "none",
];

/// How an install went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Installed {
    Done,
    /// The player refused (or closed) the administrator prompt.
    Refused,
    /// The package manager, or the step after it, failed.
    Failed,
    /// pkexec could not be started.
    NotStarted,
}

impl InstallPlan {
    /// Installs the packages through pkexec (the administrator prompt), then runs `then` as the player.
    pub fn run(&self) -> Installed {
        if self.packages.is_empty() {
            return Installed::Done;
        }
        let packages = Command::new("pkexec")
            .arg(self.manager.program())
            .args(self.manager.args(&self.packages))
            .output();
        match packages {
            Err(_) => return Installed::NotStarted,
            Ok(out) if matches!(out.status.code(), Some(126 | 127)) => return Installed::Refused,
            Ok(out) if !out.status.success() => return Installed::Failed,
            Ok(_) => {}
        }
        if let Some((program, args)) = self.then.as_ref().and_then(|t| t.split_first()) {
            let ok = Command::new(program)
                .args(args)
                .output()
                .is_ok_and(|out| out.status.success());
            if !ok {
                return Installed::Failed;
            }
        }
        Installed::Done
    }

    /// The whole thing as a shell line, for the player and the docs.
    pub fn command(&self) -> String {
        let mut line = self.manager.command(&self.packages);
        if let Some(then) = &self.then {
            line.push_str(" && ");
            line.push_str(&then.join(" "));
        }
        line
    }
}

impl PackageManager {
    pub fn program(self) -> &'static str {
        match self {
            Self::Pacman => "pacman",
            Self::Dnf => "dnf",
        }
    }
    pub fn args(self, packages: &[String]) -> Vec<String> {
        let mut args: Vec<String> = match self {
            Self::Pacman => ["-S", "--needed", "--noconfirm"].map(str::to_owned).into(),
            Self::Dnf => ["install", "-y"].map(str::to_owned).into(),
        };
        args.extend(packages.iter().cloned());
        args
    }
    /// `pacman`/`dnf` by name, for the report.
    pub fn name(self) -> &'static str {
        self.program()
    }

    pub fn command(self, packages: &[String]) -> String {
        std::iter::once(self.program().to_owned())
            .chain(self.args(packages))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// Detect supported families from the standard os-release file. Unknown distros get no install action.
pub fn package_manager_from_os_release(text: &str) -> Option<PackageManager> {
    let value = |key: &str| {
        text.lines().find_map(|line| {
            let (k, v) = line.split_once('=')?;
            (k == key).then(|| v.trim_matches('"').trim_matches('\'').to_ascii_lowercase())
        })
    };
    let id = value("ID").unwrap_or_default();
    let like = value("ID_LIKE").unwrap_or_default();
    let ids = format!("{id} {like}");
    if ids
        .split_whitespace()
        .any(|s| matches!(s, "arch" | "cachyos" | "manjaro"))
    {
        Some(PackageManager::Pacman)
    } else if ids
        .split_whitespace()
        .any(|s| matches!(s, "fedora" | "nobara"))
        && id != "bazzite"
    {
        Some(PackageManager::Dnf)
    } else {
        None
    }
}

pub fn detected_package_manager() -> Option<PackageManager> {
    if std::path::Path::new("/run/ostree-booted").exists()
        || std::path::Path::new("/.flatpak-info").exists()
    {
        return None;
    }
    package_manager_from_os_release(&std::fs::read_to_string("/etc/os-release").ok()?)
}

/// Map upstream's required executable names to packages for a supported distro. Mesa build dependencies which have
/// Meson wraps (such as wayland-protocols) are deliberately not treated as host package requirements.
pub fn install_plan(tools: &[String], manager: PackageManager) -> Option<InstallPlan> {
    let mut packages = Vec::<String>::new();
    // A Rust is installed (its cargo was found) but not rustup: the distribution's own. The launcher never replaces
    // or adds to it; the player is told how instead.
    let system_rust = !tools.iter().any(|t| t == "cargo") && tools.iter().any(|t| t == "rustup");
    let mut note = None;
    for tool in tools {
        let name = tool.split_whitespace().next().unwrap_or(tool);
        if system_rust && name == "rustup" {
            note = Some(match manager {
                PackageManager::Pacman => NOTE_ARCH_RUST,
                PackageManager::Dnf => NOTE_FEDORA_RUST,
            });
            continue;
        }
        let package = match (manager, name) {
            (_, "pkg-config") => match manager {
                PackageManager::Pacman => "pkgconf",
                PackageManager::Dnf => "pkgconf-pkg-config",
            },
            (PackageManager::Pacman, "pkg-config:libdrm" | "pkg-config:libdrm_amdgpu") => "libdrm",
            (PackageManager::Dnf, "pkg-config:libdrm" | "pkg-config:libdrm_amdgpu") => {
                "libdrm-devel"
            }
            (PackageManager::Pacman, "pkg-config:wayland-protocols") => "wayland-protocols",
            (PackageManager::Dnf, "pkg-config:wayland-protocols") => "wayland-protocols-devel",
            (PackageManager::Pacman, "pkg-config:xrandr") => "libxrandr",
            (PackageManager::Dnf, "pkg-config:xrandr") => "libXrandr-devel",
            (PackageManager::Pacman, "pkg-config:x11-xcb") => "libx11",
            (PackageManager::Dnf, "pkg-config:x11-xcb") => "libX11-devel",
            (PackageManager::Pacman, "pkg-config:wayland-scanner") => "wayland",
            (PackageManager::Dnf, "pkg-config:wayland-scanner") => "wayland-devel",
            (PackageManager::Pacman, "pkg-config:zlib") => "zlib",
            (PackageManager::Dnf, "pkg-config:zlib") => "zlib-devel",
            (PackageManager::Pacman, "pkg-config:libzstd") => "zstd",
            (PackageManager::Dnf, "pkg-config:libzstd") => "libzstd-devel",
            (PackageManager::Pacman, "pkg-config:wayland-client" | "pkg-config:wayland-server") => {
                "wayland"
            }
            (PackageManager::Dnf, "pkg-config:wayland-client" | "pkg-config:wayland-server") => {
                "wayland-devel"
            }
            (
                PackageManager::Pacman,
                "pkg-config:xcb"
                | "pkg-config:xcb-randr"
                | "pkg-config:xcb-shm"
                | "pkg-config:xcb-dri3"
                | "pkg-config:xcb-present"
                | "pkg-config:xcb-xfixes"
                | "pkg-config:xcb-sync",
            ) => "libxcb",
            (
                PackageManager::Dnf,
                "pkg-config:xcb"
                | "pkg-config:xcb-randr"
                | "pkg-config:xcb-shm"
                | "pkg-config:xcb-dri3"
                | "pkg-config:xcb-present"
                | "pkg-config:xcb-xfixes"
                | "pkg-config:xcb-sync",
            ) => "libxcb-devel",
            (PackageManager::Pacman, "pkg-config:xshmfence") => "libxshmfence",
            (PackageManager::Dnf, "pkg-config:xshmfence") => "libxshmfence-devel",
            (_, "git" | "curl" | "unzip" | "tar" | "xz" | "make" | "flex" | "bison") => name,
            (PackageManager::Pacman, "ninja") => "ninja",
            (PackageManager::Dnf, "ninja") => "ninja-build",
            (PackageManager::Pacman, "python3") => "python",
            (PackageManager::Dnf, "python3") => "python3",
            (PackageManager::Pacman, "glslangValidator") => "glslang",
            (PackageManager::Dnf, "glslangValidator") => "glslang",
            (_, "clang-cl") => "clang",
            (_, "lld-link") => "lld",
            (_, "llvm-lib") => "llvm",
            (PackageManager::Pacman, "x86_64-w64-mingw32-gcc" | "x86_64-w64-mingw32-g++") => {
                "mingw-w64-gcc"
            }
            (PackageManager::Dnf, "x86_64-w64-mingw32-g++") => "mingw64-gcc-c++",
            (PackageManager::Dnf, "x86_64-w64-mingw32-gcc") => "mingw64-gcc",
            (PackageManager::Pacman, "x86_64-w64-mingw32-strip") => "mingw-w64-binutils",
            (PackageManager::Dnf, "x86_64-w64-mingw32-strip") => "mingw64-binutils",
            (PackageManager::Pacman, "widl") => "wine",
            (PackageManager::Dnf, "widl") => "wine-devel",
            (_, "cargo" | "rustup") => "rustup",
            (_, "systemd-run") => "systemd",
            (_, "unshare") => "util-linux",
            (PackageManager::Pacman, "cc" | "c++") => "gcc",
            (PackageManager::Dnf, "cc") => "gcc",
            (PackageManager::Dnf, "c++") => "gcc-c++",
            _ => return None,
        };
        if !packages.iter().any(|p| p == package) {
            packages.push(package.to_owned());
        }
    }
    // Fedora's rustup package is only the installer: rustup and cargo come from running it as the user. Planned
    // only when there is no Rust at all (above), so there is nothing of the player's to disturb.
    let then = (manager == PackageManager::Dnf && packages.iter().any(|p| p == "rustup"))
        .then(|| RUSTUP_INIT.iter().map(|s| s.to_string()).collect());
    (!packages.is_empty() || note.is_some()).then_some(InstallPlan {
        manager,
        packages,
        then,
        note,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_tools_on_path() {
        let dir = tempfile::tempdir().unwrap();
        for tool in SETUP_TOOLS.iter().filter(|t| **t != "widl") {
            let p = dir.path().join(tool);
            std::fs::write(&p, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&p, std::os::unix::fs::PermissionsExt::from_mode(0o755))
                .unwrap();
        }
        let pkg_config = dir.path().join("pkg-config");
        std::fs::write(&pkg_config, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(
            &pkg_config,
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();
        let host = HostToolchain {
            path: Some(dir.path().as_os_str().to_owned()),
        };
        assert_eq!(host.missing(), ["widl"]);
        assert_eq!(
            HostToolchain { path: None }.missing().len(),
            SETUP_TOOLS.len() + MESA_MODULES.len()
        );
    }

    #[test]
    fn package_managers_are_known_by_os_release() {
        use PackageManager::*;
        for (text, expected) in [
            ("NAME=\"Arch Linux\"\nID=arch\n", Some(Pacman)),
            ("NAME=CachyOS\nID=cachyos\nID_LIKE=arch\n", Some(Pacman)),
            (
                "NAME=EndeavourOS\nID=endeavouros\nID_LIKE=arch\n",
                Some(Pacman),
            ),
            (
                "NAME=\"Manjaro Linux\"\nID=manjaro\nID_LIKE=arch\n",
                Some(Pacman),
            ),
            ("NAME=\"Fedora Linux\"\nID=fedora\n", Some(Dnf)),
            (
                "NAME=Nobara\nID=nobara\nID_LIKE=\"rhel centos fedora\"\n",
                Some(Dnf),
            ),
            ("NAME=Bazzite\nID=bazzite\nID_LIKE=\"fedora\"\n", None),
            ("NAME=Ubuntu\nID=ubuntu\nID_LIKE=debian\n", None),
            ("", None),
        ] {
            assert_eq!(package_manager_from_os_release(text), expected, "{text}");
        }
    }

    #[test]
    fn a_distributions_own_rust_is_left_alone() {
        // No Rust at all: rustup is installed (and on Fedora set up for the user).
        let none = ["cargo".to_owned(), "rustup".to_owned()];
        assert_eq!(
            install_plan(&none, PackageManager::Pacman)
                .unwrap()
                .packages,
            ["rustup"]
        );
        assert!(
            install_plan(&none, PackageManager::Dnf)
                .unwrap()
                .then
                .is_some()
        );
        // cargo found, rustup not: the distribution's Rust. Nothing Rust is installed or run; a note says how.
        let system = ["rustup".to_owned(), "ninja".to_owned()];
        let arch = install_plan(&system, PackageManager::Pacman).unwrap();
        assert_eq!(
            (arch.packages.as_slice(), arch.then.is_none()),
            (&["ninja".to_owned()][..], true)
        );
        assert_eq!(arch.note, Some(NOTE_ARCH_RUST));
        let fedora = install_plan(&system, PackageManager::Dnf).unwrap();
        assert_eq!(fedora.packages, ["ninja-build"]);
        assert_eq!((fedora.then, fedora.note), (None, Some(NOTE_FEDORA_RUST)));
        // Only rustup missing: a plan that is just the note, and running it installs nothing.
        let only = install_plan(&["rustup".to_owned()], PackageManager::Dnf).unwrap();
        assert!(only.packages.is_empty());
        assert_eq!(only.run(), Installed::Done);
    }

    #[test]
    fn rustups_folder_comes_first_for_the_launchers_builds() {
        let path = with_dir(
            Some("/usr/bin:/home/u/.cargo/bin:/bin".into()),
            Some(PathBuf::from("/home/u/.cargo/bin")),
        )
        .unwrap();
        assert_eq!(path, "/home/u/.cargo/bin:/usr/bin:/bin");
    }

    #[test]
    fn upstream_mesa_libraries_map_to_packages_and_fedora_sets_up_rustup() {
        let needs = [
            "pkg-config:wayland-protocols >= 1.49".to_owned(),
            "pkg-config:x11-xcb".to_owned(),
            "pkg-config:xrandr >= 1.3".to_owned(),
            "pkg-config:xshmfence >= 1.1".to_owned(),
            "x86_64-w64-mingw32-g++".to_owned(),
            "cargo".to_owned(),
        ];
        let arch = install_plan(&needs, PackageManager::Pacman).unwrap();
        assert_eq!(
            arch.packages,
            [
                "wayland-protocols",
                "libx11",
                "libxrandr",
                "libxshmfence",
                "mingw-w64-gcc",
                "rustup"
            ]
        );
        assert_eq!(arch.then, None);
        let fedora = install_plan(&needs, PackageManager::Dnf).unwrap();
        assert_eq!(
            fedora.packages,
            [
                "wayland-protocols-devel",
                "libX11-devel",
                "libXrandr-devel",
                "libxshmfence-devel",
                "mingw64-gcc-c++",
                "rustup"
            ]
        );
        assert!(
            fedora
                .command()
                .ends_with(" && rustup-init -y --no-modify-path --default-toolchain none")
        );
        // Every library the check asks for has a package on both.
        for module in MESA_MODULES {
            let need = [format!("pkg-config:{module}")];
            for manager in [PackageManager::Pacman, PackageManager::Dnf] {
                assert!(
                    install_plan(&need, manager).is_some(),
                    "{module} on {manager:?}"
                );
            }
        }
    }

    #[test]
    fn supported_build_tools_still_map_to_native_packages() {
        let tools = ["ninja".into(), "clang-cl".into(), "widl".into()];
        assert_eq!(
            install_plan(&tools, PackageManager::Pacman)
                .unwrap()
                .packages,
            ["ninja", "clang", "wine"]
        );
        assert_eq!(
            install_plan(&tools, PackageManager::Dnf).unwrap().packages,
            ["ninja-build", "clang", "wine-devel"]
        );
    }
}

#[cfg(test)]
mod readme {
    use super::*;

    /// The README's manual install commands are what the launcher would install on a bare system, word for word.
    #[test]
    fn readme_install_commands_match_the_install_plan() {
        let readme = include_str!("../../README.md");
        let everything: Vec<String> = SETUP_TOOLS
            .iter()
            .map(|t| t.to_string())
            .chain(MESA_MODULES.iter().map(|m| format!("pkg-config:{m}")))
            .collect();
        for manager in [PackageManager::Pacman, PackageManager::Dnf] {
            let plan = install_plan(&everything, manager).unwrap();
            let command = format!("sudo {}", manager.command(&plan.packages));
            let command = command
                .replace(" --noconfirm", "")
                .replace("install -y", "install");
            assert!(
                readme.lines().any(|line| line == command),
                "README needs this line:\n{command}"
            );
            if let Some(then) = &plan.then {
                let then = then.join(" ");
                assert!(readme.contains(&then), "README needs: {then}");
            }
        }
    }
}
