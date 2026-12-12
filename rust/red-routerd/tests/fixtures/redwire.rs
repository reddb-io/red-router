use reddb_client::redwire::{Auth, ConnectOptions, TlsConfig};
use url::Url;

// Raw fixture writes must use the same transport and credentials as the router.
pub fn disposable_redwire_options(parsed: &Url) -> ConnectOptions {
    assert_eq!(
        std::env::var("RED_ROUTER_TEST_DISPOSABLE").as_deref(),
        Ok("1")
    );
    assert!(matches!(parsed.scheme(), "red" | "reds"));
    let decode = |s: &str| {
        percent_encoding::percent_decode_str(s)
            .decode_utf8()
            .unwrap()
            .into_owned()
    };
    let param = |name: &str| {
        parsed
            .query_pairs()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
    };
    let auth = match (parsed.username(), parsed.password(), param("token")) {
        ("", None, None) => Auth::Anonymous,
        ("", None, Some(token)) => Auth::Bearer(token),
        (user, Some(pass), None) if !user.is_empty() => Auth::Basic {
            user: decode(user),
            pass: decode(pass),
        },
        _ => panic!("invalid credentials for disposable RedDB"),
    };
    let options = ConnectOptions::new(parsed.host_str().unwrap(), parsed.port().unwrap_or(5050))
        .with_auth(auth);
    match (parsed.scheme(), param("ca")) {
        ("reds", Some(ca)) => options
            .with_tls(TlsConfig::from_files(Some(std::path::Path::new(&ca)), None, None).unwrap()),
        ("reds", None) => options.with_tls(TlsConfig::new()),
        ("red", None) => options,
        _ => panic!("a RedDB test CA requires reds://"),
    }
}
