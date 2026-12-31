//! Build identity. Development and production must never own the same service or data.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Environment {
    Main,
    Dev,
}

impl Environment {
    pub const fn current() -> Self {
        match option_env!("MANEKI_ENV") {
            Some(value) => match value.as_bytes() {
                b"main" => Self::Main,
                _ => Self::Dev,
            },
            None => Self::Dev,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Dev => "dev",
        }
    }

    pub const fn port(self) -> u16 {
        match self {
            Self::Main => 19232,
            Self::Dev => 19233,
        }
    }

    pub const fn data_folder(self) -> &'static str {
        match self {
            Self::Main => ".maneki",
            Self::Dev => ".maneki-dev",
        }
    }

    #[cfg(unix)]
    pub const fn service_label(self) -> &'static str {
        match self {
            Self::Main => "com.nhonn.maneki.host",
            Self::Dev => "com.nhonn.maneki.dev.host",
        }
    }

    #[cfg(unix)]
    pub const fn systemd_unit(self) -> &'static str {
        match self {
            Self::Main => "maneki-host.service",
            Self::Dev => "maneki-dev-host.service",
        }
    }

    #[cfg(windows)]
    pub const fn windows_value(self) -> &'static str {
        match self {
            Self::Main => "ManekiHost",
            Self::Dev => "ManekiDevHost",
        }
    }

    #[cfg(windows)]
    pub const fn supervisor(self) -> &'static str {
        match self {
            Self::Main => "maneki-hostw.exe",
            Self::Dev => "maneki-dev-hostw.exe",
        }
    }

    pub const fn cloud_url(self) -> &'static str {
        match self {
            Self::Main => "https://api.codync.dev",
            Self::Dev => "https://dev-api.codync.dev",
        }
    }

    /// The public half of the cloud's device certificate key (b64url Ed25519), `DEVICE_CERT_KEY` in `cloud/`.
    pub const fn device_cert_key(self) -> &'static str {
        match self {
            Self::Main => "jhV6Zn1dssGFaqaQKAKtthx_YGia3RZfF7nQ9iRGif4",
            Self::Dev => "9ppxYC4IiF7d4FEKIxFr0AdUoI0IDOP5y6cZa-OC2YQ",
        }
    }

    pub const fn url_scheme(self) -> &'static str {
        match self {
            Self::Main => "maneki",
            Self::Dev => "maneki-dev",
        }
    }

    pub fn require_release_updates(self) -> anyhow::Result<()> {
        anyhow::ensure!(self == Self::Main, "a development build does not install production updates; rebuild it");
        Ok(())
    }
}
