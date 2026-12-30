//! Secure password credential resolution from various carrier options.
//! License: GPL-3.0-or-later

use std::fmt;
use std::io::{self, BufRead, Read};
use std::path::PathBuf;

use wordf::crypto::agile::zeroize_slice;
use wordf::transaction::atomic::open_regular_file;

pub const MAX_PASSWORD_BYTES: usize = 4096;

#[derive(Clone)]
pub(crate) struct Password(pub(crate) String);

impl Password {
    pub(crate) fn into_string(mut self) -> String {
        std::mem::take(&mut self.0)
    }
}

impl Drop for Password {
    fn drop(&mut self) {
        clear_password(&mut self.0);
    }
}

pub(crate) fn clear_password(password: &mut String) {
    // Writing zeros keeps the buffer valid UTF-8.
    zeroize_slice(unsafe { password.as_bytes_mut() });
}

#[derive(Default, Clone)]
pub struct PasswordOptions {
    pub raw: Option<Password>,
    pub prompt: bool,
    pub file: Option<PathBuf>,
    pub stdin: bool,
    pub env_var: Option<String>,
    pub flag_count: usize,
}

impl fmt::Debug for PasswordOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PasswordOptions")
            .field("raw", &self.raw.as_ref().map(|_| "<redacted>"))
            .field("prompt", &self.prompt)
            .field("file", &self.file)
            .field("stdin", &self.stdin)
            .field("env_var", &self.env_var)
            .field("flag_count", &self.flag_count)
            .finish()
    }
}

impl PasswordOptions {
    pub fn validate_and_resolve(&mut self) -> Result<Option<Password>, i32> {
        let distinct_count = self.raw.is_some() as usize
            + self.prompt as usize
            + self.file.is_some() as usize
            + self.stdin as usize
            + self.env_var.is_some() as usize;

        if self.flag_count > 1 || distinct_count > 1 {
            eprintln!(
                "Error: Multiple password options specified. Please specify only one of --password, --password-prompt, --password-file, --password-stdin, or --password-env."
            );
            return Err(2);
        }

        if let Some(p) = self.raw.take() {
            return Ok(Some(p));
        }

        if self.prompt {
            match rpassword::prompt_password("Enter decryption password: ") {
                Ok(p) => return Ok(Some(Password(p))),
                Err(e) => {
                    eprintln!("Error: Failed to prompt for password: {}", e);
                    return Err(2);
                }
            }
        }

        if let Some(ref file_path) = self.file {
            let file = match open_regular_file(file_path) {
                Ok(f) => f,
                Err(e) => {
                    eprintln!(
                        "Error: Failed to read password from file {:?}: {}",
                        file_path, e
                    );
                    return Err(2);
                }
            };
            let mut buf = Vec::new();
            if let Err(e) = file
                .take(MAX_PASSWORD_BYTES as u64 + 1)
                .read_to_end(&mut buf)
            {
                eprintln!(
                    "Error: Failed to read password from file {:?}: {}",
                    file_path, e
                );
                zeroize_slice(&mut buf);
                return Err(2);
            }
            if buf.len() > MAX_PASSWORD_BYTES {
                eprintln!(
                    "Error: Password file {:?} exceeds maximum allowed length of {} bytes.",
                    file_path, MAX_PASSWORD_BYTES
                );
                zeroize_slice(&mut buf);
                return Err(2);
            }
            let mut content = match String::from_utf8(buf) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!(
                        "Error: Password file {:?} is not valid UTF-8: {}",
                        file_path,
                        e.utf8_error()
                    );
                    zeroize_slice(&mut e.into_bytes());
                    return Err(2);
                }
            };
            content.truncate(content.trim_end_matches(['\r', '\n']).len());
            return Ok(Some(Password(content)));
        }

        if self.stdin {
            let stdin = io::stdin();
            let mut buf = Vec::new();
            let mut handle = stdin.lock().take(MAX_PASSWORD_BYTES as u64 + 1);
            match handle.read_until(b'\n', &mut buf) {
                Ok(0) => {
                    eprintln!("Error: Failed to read password from stdin: unexpected EOF.");
                    return Err(2);
                }
                Ok(_) => {
                    if buf.len() > MAX_PASSWORD_BYTES {
                        eprintln!(
                            "Error: Password from stdin exceeds maximum allowed length of {} bytes.",
                            MAX_PASSWORD_BYTES
                        );
                        zeroize_slice(&mut buf);
                        return Err(2);
                    }
                    let mut line = match String::from_utf8(buf) {
                        Ok(s) => s,
                        Err(e) => {
                            eprintln!(
                                "Error: Password from stdin is not valid UTF-8: {}",
                                e.utf8_error()
                            );
                            zeroize_slice(&mut e.into_bytes());
                            return Err(2);
                        }
                    };
                    line.truncate(line.trim_end_matches(['\r', '\n']).len());
                    return Ok(Some(Password(line)));
                }
                Err(e) => {
                    eprintln!("Error: Failed to read password from stdin: {}", e);
                    zeroize_slice(&mut buf);
                    return Err(2);
                }
            }
        }

        if let Some(ref env_name) = self.env_var {
            match std::env::var(env_name) {
                Ok(val) => return Ok(Some(Password(val))),
                Err(_) => {
                    eprintln!(
                        "Error: Password environment variable '{}' is not set.",
                        env_name
                    );
                    return Err(2);
                }
            }
        }

        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_password_options_debug_redacts_raw() {
        let opts = PasswordOptions {
            raw: Some(Password("SuperSecret123!".to_string())),
            flag_count: 1,
            ..Default::default()
        };
        let dbg = format!("{:?}", opts);
        assert!(!dbg.contains("SuperSecret123!"));
        assert!(dbg.contains("<redacted>"));
    }

    #[test]
    fn test_repeated_password_flag_rejected() {
        let mut opts = PasswordOptions {
            raw: Some(Password("second".to_string())),
            flag_count: 2,
            ..Default::default()
        };
        assert!(matches!(opts.validate_and_resolve(), Err(2)));
    }
}
