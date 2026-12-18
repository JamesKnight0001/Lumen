//! The 64-bit GNU hosted targets whose platform modules (such as the desktop
//! `ui` backends) the import resolver can select. The driver's full target list,
//! which also covers macOS and WASI, is `SUPPORTED_HOSTED_TARGETS` in main.rs;
//! a target missing here resolves imports without platform selection.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HostedTarget {
    LinuxGnuX64,
    LinuxGnuArm64,
    WindowsGnuX64,
}

impl HostedTarget {
    pub const fn cli_triple(self) -> &'static str {
        match self {
            Self::LinuxGnuX64 => "x86_64-unknown-linux-gnu",
            Self::LinuxGnuArm64 => "aarch64-unknown-linux-gnu",
            Self::WindowsGnuX64 => "x86_64-pc-windows-gnu",
        }
    }

    pub const fn llvm_triple(self) -> &'static str {
        match self {
            Self::LinuxGnuX64 => "x86_64-unknown-linux-gnu",
            Self::LinuxGnuArm64 => "aarch64-unknown-linux-gnu",
            Self::WindowsGnuX64 => "x86_64-w64-windows-gnu",
        }
    }

    pub const fn is_linux(self) -> bool {
        matches!(self, Self::LinuxGnuX64 | Self::LinuxGnuArm64)
    }

    pub const fn exe_suffix(self) -> &'static str {
        match self {
            Self::LinuxGnuX64 | Self::LinuxGnuArm64 => "",
            Self::WindowsGnuX64 => ".exe",
        }
    }

    pub fn parse(triple: &str) -> Option<Self> {
        match triple {
            "x86_64-unknown-linux-gnu" => Some(Self::LinuxGnuX64),
            "aarch64-unknown-linux-gnu" => Some(Self::LinuxGnuArm64),
            "x86_64-pc-windows-gnu" => Some(Self::WindowsGnuX64),
            _ => None,
        }
    }

    pub const fn host() -> Option<Self> {
        if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            Some(Self::LinuxGnuX64)
        } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
            Some(Self::LinuxGnuArm64)
        } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
            Some(Self::WindowsGnuX64)
        } else {
            None
        }
    }

    /// Linux can cross-link the Windows GNU target when a MinGW-w64 sysroot is
    /// installed. Other cross directions currently lack a supported sysroot.
    pub const fn cross_supported_from_host(self) -> bool {
        matches!(
            (Self::host(), self),
            (Some(Self::LinuxGnuX64), Self::WindowsGnuX64)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::HostedTarget;

    #[test]
    fn supported_targets_have_explicit_llvm_triples_and_suffixes() {
        assert_eq!(
            HostedTarget::LinuxGnuX64.llvm_triple(),
            "x86_64-unknown-linux-gnu"
        );
        assert_eq!(HostedTarget::LinuxGnuX64.exe_suffix(), "");
        assert_eq!(
            HostedTarget::WindowsGnuX64.llvm_triple(),
            "x86_64-w64-windows-gnu"
        );
        assert_eq!(HostedTarget::WindowsGnuX64.exe_suffix(), ".exe");
        assert_eq!(
            HostedTarget::parse("x86_64-pc-windows-gnu"),
            Some(HostedTarget::WindowsGnuX64)
        );
        assert_eq!(HostedTarget::parse("x86_64-unknown-linux-musl"), None);
    }
}
