use hub_mod_jira::{adf::adf_to_markdown, to_adf::markdown_to_adf};
fn who(h: &str) -> Option<(String, String)> { (h == "anna").then(|| ("5b10ac8d82e05b22cc7d4ef5".into(), "Anna".into())) }
#[test]
fn heldout() {
    let all: Vec<String> = serde_json::from_str(&std::fs::read_to_string(std::env::var("CORPUS").unwrap()).unwrap()).unwrap();
    let mut out = String::new();
    for s in &all {
        let one = markdown_to_adf(s, &who);
        let back = adf_to_markdown(&one);
        let two = markdown_to_adf(&back, &who);
        let three = markdown_to_adf(&adf_to_markdown(&two), &who);
        out.push_str(&serde_json::json!({"md": s, "adf": one, "back": back, "stable1": one == two, "stable2": two == three, "adf2": two}).to_string());
        out.push('\n');
    }
    std::fs::write(std::env::var("DUMP").unwrap(), out).unwrap();
}
