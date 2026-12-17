//! Authentication primitives. RECON_SPEC.md §12.1.
//!
//! Pure computation only — no database, no clock of its own, no randomness that is not
//! passed in or drawn from the OS. Every security property in §12.1 is therefore assertable
//! in a unit test:
//!
//! | Property | Where it is enforced | Where it is proven |
//! |---|---|---|
//! | Passwords are memory-hard hashed | [`password`] | `password::tests` |
//! | Sign-in does not disclose which accounts exist | [`password::verify_or_dummy`] | `password::tests::unknown_account_costs_the_same` |
//! | Refresh tokens are single-use, and reuse kills the lineage | [`refresh`] | `refresh::tests` |
//! | Refresh tokens are stored only as hashes | [`secret`] | `secret::tests` |
//! | Access tokens cannot be forged or cross-signed | [`token`] | `token::tests` |
//! | Recovery codes are single-use and stored hashed | [`mfa`] | `mfa::tests` |

pub mod mfa;
pub mod password;
pub mod refresh;
pub mod secret;
pub mod token;
pub mod vault;
