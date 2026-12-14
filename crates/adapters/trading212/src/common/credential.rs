// -------------------------------------------------------------------------------------------------
//  Copyright (C) 2015-2026 Nautech Systems Pty Ltd. All rights reserved.
//  https://nautechsystems.io
//
//  Licensed under the GNU Lesser General Public License Version 3.0 (the "License");
//  You may not use this file except in compliance with the License.
//  You may obtain a copy of the License at https://www.gnu.org/licenses/lgpl-3.0.en.html
//
//  Unless required by applicable law or agreed to in writing, software
//  distributed under the License is distributed on an "AS IS" BASIS,
//  WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
//  See the License for the specific language governing permissions and
//  limitations under the License.
// -------------------------------------------------------------------------------------------------

//! API credentials for Trading 212.

use std::fmt::Debug;

use base64::{Engine, engine::general_purpose::STANDARD};
use nautilus_core::{
    env::get_or_env_var,
    string::secret::{REDACTED, SecretString},
};

use super::enums::Trading212Environment;

/// API key pair used for HTTP Basic authentication.
#[derive(Clone)]
pub struct Credential {
    api_key: SecretString,
    api_secret: SecretString,
}

impl Debug for Credential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct(stringify!(Credential))
            .field("api_key", &REDACTED)
            .field("api_secret", &REDACTED)
            .finish()
    }
}

impl Credential {
    /// Creates a credential from an explicit key pair.
    ///
    /// # Errors
    ///
    /// Returns an error if either value is empty or contains characters that cannot appear in
    /// an HTTP Basic credential (whitespace, control characters, or `:` in the key).
    pub fn new(api_key: SecretString, api_secret: SecretString) -> anyhow::Result<Self> {
        let key = api_key.expose_secret();
        let secret = api_secret.expose_secret();

        if key.is_empty() || secret.is_empty() {
            anyhow::bail!("Trading 212 API key and secret must be non-empty");
        }

        if key.contains(':') {
            anyhow::bail!("Trading 212 API key must not contain ':'");
        }

        if key
            .chars()
            .chain(secret.chars())
            .any(|c| !c.is_ascii_graphic())
        {
            anyhow::bail!("Trading 212 API key and secret must be visible ASCII characters");
        }

        Ok(Self {
            api_key,
            api_secret,
        })
    }

    /// Resolves a credential from explicit values, falling back to the environment variables
    /// for `environment`.
    ///
    /// # Errors
    ///
    /// Returns an error if a value is missing from both sources or fails validation.
    pub fn resolve(
        api_key: Option<&SecretString>,
        api_secret: Option<&SecretString>,
        environment: Trading212Environment,
    ) -> anyhow::Result<Self> {
        let (key_var, secret_var) = environment.credential_env_vars();
        let key = get_or_env_var(api_key.map(|s| s.expose_secret().to_owned()), key_var)?;
        let secret = get_or_env_var(api_secret.map(|s| s.expose_secret().to_owned()), secret_var)?;
        Self::new(SecretString::from(key), SecretString::from(secret))
    }

    /// Returns the `Authorization` header value (`Basic base64(key:secret)`).
    #[must_use]
    pub fn authorization_header(&self) -> SecretString {
        let raw = format!(
            "{}:{}",
            self.api_key.expose_secret(),
            self.api_secret.expose_secret()
        );
        SecretString::from(format!("Basic {}", STANDARD.encode(raw)))
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    fn test_authorization_header_matches_documented_scheme() {
        let credential =
            Credential::new(SecretString::from("key"), SecretString::from("secret")).unwrap();

        // base64("key:secret")
        assert_eq!(
            credential.authorization_header().expose_secret(),
            "Basic a2V5OnNlY3JldA=="
        );
    }

    #[rstest]
    #[case("", "secret")]
    #[case("key", "")]
    #[case("ke:y", "secret")]
    #[case("k ey", "secret")]
    #[case("key", "sec\nret")]
    fn test_invalid_credentials_are_rejected(#[case] key: &str, #[case] secret: &str) {
        assert!(Credential::new(SecretString::from(key), SecretString::from(secret)).is_err());
    }

    #[rstest]
    fn test_debug_redacts_secrets() {
        let credential = Credential::new(
            SecretString::from("KEYVALUE123"),
            SecretString::from("SECRETVALUE456"),
        )
        .unwrap();
        let debug = format!("{credential:?}");

        assert!(!debug.contains("KEYVALUE123"));
        assert!(!debug.contains("SECRETVALUE456"));
        assert!(debug.contains("<redacted>"));
    }
}
