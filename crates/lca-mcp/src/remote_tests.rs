use super::*;

// Verifies: gh #53 - PKCE matches the RFC 7636 appendix vector
// (the bridge carries its own pair, not the subscription kit's,
// for NFR-1's budget).
#[test]
fn pkce_matches_the_rfc_vector() {
    use sha2::Digest as _;
    let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    let challenge = base64url(&sha2::Sha256::digest(verifier.as_bytes()));
    assert_eq!(challenge, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    let (verifier, challenge) = pkce_pair().expect("random pair");
    assert_eq!(verifier.len(), 43);
    assert_eq!(challenge.len(), 43);
    assert_eq!(percent_encode("a b/c?"), "a%20b%2Fc%3F");
}
