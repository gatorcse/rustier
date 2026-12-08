use rustier_versions::previous_stable_version;

fn check(version: &str, expected_previous: &str) {
    assert_eq!(
        previous_stable_version(version).as_deref(),
        Some(expected_previous)
    );
}

fn check_empty(version: &str) {
    assert_eq!(previous_stable_version(version), None);
}

#[test]
fn previous_versions() {
    check("0.1.2", "0.1.1");
    check("1.1", "1.0");
    check("1.1+3", "1.1");
    check("1.1-RC2", "1.0");

    check("1.007", "1.6");
    check("1.0.2147483647", "1.0.2147483646");
    check("1.0.2147483648", "1.0.2147483647");
    check("1.0.20231231120000", "1.0.20231231119999");
    check("1.0.20231231120000-RC1", "1.0.20231231119999");
    check("1.0.20231231120000-RC1+3", "1.0.20231231119999");
    check("1.0.20231231120000+3", "1.0.20231231120000");
    check(
        "1.0.100000000000000000000000000000",
        "1.0.99999999999999999999999999999",
    );

    check_empty("1.0.00000000000000000000");
    check_empty("1.0-RC2");
    check_empty("1.0-RC2+43");
    check_empty("0.0.0+3-70919203-SNAPSHOT");
}
