use hub_mod_jira::{adf::adf_to_markdown, to_adf::markdown_to_adf};
fn who(h: &str) -> Option<(String, String)> { (h == "anna").then(|| ("5b10ac8d82e05b22cc7d4ef5".into(), "Anna".into())) }
fn indent(text: &str, first: &str, rest: &str) -> String {
    text.lines().enumerate().map(|(i, l)| format!("{}{l}", if i == 0 { first } else { rest })).collect::<Vec<_>>().join("\n")
}
#[test]
fn dump() {
    let leaves = ["text", "# Head", "## **b** `c`", "**b _i_ ~~s~~ `c`**", "[**l** `c`](https://e.com)", "`a`", "- a\n- b", "1. a\n2. b", "3) x", "- [ ] t\n- [x] u", "- [ ] a\n  - [ ] b", "- [ ] a\n  - b", "- [x] ", "```rust\nlet x;\n```", "    code", "```\n```", "> q", "> **Info**\n>\n> body", "> **Warning**\n>\n> - a", "| a | b |\n|---|---|\n| 1 | `x` |", "| a |\n|---|", "---", "a\\\nb", "a  \nb", "![i](https://e.com/i.png)", "![i](data:image/png;base64,xx)", "[x](javascript:alert(1))", "<div>\nhtml\n</div>", "a <b>x</b> c", "@anna hej", "**@anna**", "`@anna`", "Zażółć \\*gęślą\\*", "https://e.com/a_(b)", "<https://e.com>", "<a@b.com>", "&nbsp;", "**", "", "\u{200b}", "a\u{0}b", "# ", "- ", "[](https://e.com)", "[ ](https://e.com)", "<!-- c -->", "![](x)", "~~**_`x`_**~~"];
    let wraps: [(&str, &str); 7] = [("- ", "  "), ("1. ", "   "), ("> ", "> "), ("- [ ] ", "  "), ("> **Info**\n>\n> ", "> "), ("- a\n- ", "  "), ("text\n\n- ", "  ")];
    let mut all: Vec<String> = leaves.iter().map(|s| s.to_string()).collect();
    for a in leaves { for b in leaves { all.push(format!("{a}\n\n{b}")); } }
    for l in leaves { for c in [" ", "x"] { all.push(format!("| h |\n|---|\n| {} {c}|", l.replace('\n', " ").replace('|', "\\|"))); } }
    let mut level: Vec<String> = all.iter().take(leaves.len() + 900).cloned().collect();
    for _ in 0..3 {
        let mut next = Vec::new();
        for s in &level { for (f, r) in wraps { next.push(indent(s, f, r)); } }
        all.extend(next.iter().cloned());
        level = next.into_iter().step_by(7).collect::<Vec<_>>().into_iter().take(1500).collect();
    }
    let mut out = String::new();
    for s in &all {
        let one = markdown_to_adf(s, &who);
        let back = adf_to_markdown(&one);
        let two = markdown_to_adf(&back, &who);
        let back2 = adf_to_markdown(&two);
        let three = markdown_to_adf(&back2, &who);
        out.push_str(&serde_json::json!({"md": s, "adf": one, "back": back, "stable1": one == two, "stable2": two == three, "adf2": two}).to_string());
        out.push('\n');
    }
    std::fs::write(std::env::var("DUMP").unwrap(), out).unwrap();
}
