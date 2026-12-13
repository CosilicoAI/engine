use axiom_rules_engine::migrate::replace_version_formula;

const SOURCE: &str = r#"
format: rulespec/v1
# Filing status, § 2(b)
rules:
  - name: gate_extra
    kind: derived
    entity: Household
    dtype: Judgment
    versions:
      - effective_from: 2026-01-01
        formula: other_fact
  - name: gate
    kind: derived
    entity: Household
    dtype: Judgment
    versions:
      - effective_from: 2026-01-01
        formula: |-
          (a and not b) or (not a and b)
"#;

const BLOCK: &str = "formula: |-\n          (a and not b) or (not a and b)";

#[test]
fn inline_replacement_preserves_the_following_rule() {
    for ending in ["\n", "\r\n"] {
        let source = SOURCE.replace('\n', ending);
        let expected = source.replacen("formula: other_fact", "formula: new_fact", 1);
        let actual = replace_version_formula(&source, "gate_extra", 0, "new_fact").unwrap();
        assert_eq!(actual, expected);
    }
}

#[test]
fn final_block_preserves_a_trailing_newline_or_its_absence() {
    for ending in ["\n", "\r\n"] {
        let source = SOURCE.replace('\n', ending);
        let block = BLOCK.replace('\n', ending);
        for input in [source.as_str(), source.strip_suffix(ending).unwrap()] {
            let expected = input.replacen(&block, "formula: exactly_one(a, b)", 1);
            let actual = replace_version_formula(input, "gate", 0, "exactly_one(a, b)").unwrap();
            assert_eq!(actual, expected);
        }
    }
}

#[test]
fn block_replacement_keeps_the_blank_lines_before_the_next_rule() {
    for ending in ["\n", "\r\n"] {
        for blank in ["", "    "] {
            let source = format!("{SOURCE}{blank}\n\n  # Keep this comment\n  - name: later\n")
                .replace('\n', ending);
            let block = BLOCK.replace('\n', ending);
            let expected = source.replacen(&block, "formula: exactly_one(a, b)", 1);
            let actual = replace_version_formula(&source, "gate", 0, "exactly_one(a, b)").unwrap();
            assert_eq!(actual, expected);
        }
    }
}

#[test]
fn block_replacement_removes_a_last_line_that_holds_a_tab() {
    for ending in ["\n", "\r\n"] {
        let block = format!("{BLOCK}\n\n          \t");
        let source = format!(
            "{}\n\n  - name: later\n",
            SOURCE.trim_end().replace(BLOCK, &block)
        )
        .replace('\n', ending);
        let block = block.replace('\n', ending);
        let expected = source.replacen(&block, "formula: exactly_one(a, b)", 1);
        let actual = replace_version_formula(&source, "gate", 0, "exactly_one(a, b)").unwrap();
        assert_eq!(actual, expected);
    }
}

#[test]
fn mixed_block_keeps_its_last_terminator_before_the_next_version() {
    let block = "formula: |\n          (a and not b)\r\n          or label == '§ 2'";
    let first = SOURCE.trim_end().replace(BLOCK, block);
    let source = format!(
        "# Keep this comment\r\n{first}\r\n      - effective_from: 2027-01-01\n        formula: later_fact"
    );
    let expected = source.replacen(block, "formula: exactly_one(a, b)", 1);
    let actual = replace_version_formula(&source, "gate", 0, "exactly_one(a, b)").unwrap();
    assert_eq!(actual, expected);
}
