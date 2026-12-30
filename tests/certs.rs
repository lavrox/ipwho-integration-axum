//! Alone in its own test program, because it changes the environment.
#![cfg(target_os = "linux")]

use ipwho_axum::IpWho;

#[test]
fn without_ca_certificates_the_error_says_what_to_install() {
    // SAFETY: this program has one test, and no other thread reads the environment.
    unsafe {
        std::env::remove_var("SSL_CERT_DIR");
        std::env::set_var("SSL_CERT_FILE", "/dev/null");
    }
    let built = IpWho::builder().api_key("test-key").build();
    let error = built.unwrap_err().to_string();
    assert!(error.contains("install ca-certificates"), "{error}");
    // reqwest's own reason, which is not in its message.
    assert!(error.contains("No CA certificates"), "{error}");
    assert!(!error.contains("test-key"), "{error}");
}
