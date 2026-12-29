//! Alone in its own test program, because it changes the environment.

use ipwho_axum::IpWho;

#[test]
fn the_key_comes_from_the_environment() {
    // SAFETY: this program has one test, and no other thread reads the environment.
    unsafe { std::env::remove_var("IPWHO_API_KEY") };
    let error = IpWho::from_env().unwrap_err().to_string();
    assert!(error.contains("IPWHO_API_KEY"), "{error}");

    // SAFETY: as above.
    unsafe { std::env::set_var("IPWHO_API_KEY", "from-env\n") };
    assert!(IpWho::from_env().is_ok());
}
