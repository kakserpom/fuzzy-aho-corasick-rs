/* -------------------------------------------------------------------------
 *  Tests
 * ---------------------------------------------------------------------- */
use crate::{
    FuzzyAhoCorasick, FuzzyAhoCorasickBuilder, FuzzyLimits, FuzzyPenalties, Pattern, SearchOptions,
};
use unicode_segmentation::UnicodeSegmentation;

fn make_engine() -> FuzzyAhoCorasick {
    FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(2))
        .build(["saddam", "hussein"])
}

#[test]
fn test_non_overlapping_regression_0() {
    let fac = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(2))
        .case_insensitive(true)
        .build(["NA", "MENA"]);
    let result = fac
        .search(
            "NA MENA",
            &SearchOptions::new()
                .threshold(0.6)
                .sorted()
                .non_overlapping(),
        )
        .unwrap();
    println!("Result: {result:?}");
    assert!(
        result
            .iter()
            .any(|m| m.pattern.as_str() == "MENA" && m.text == "MENA")
    );
}

#[test]
fn test_non_overlapping_regression_2() {
    let fac = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(1))
        .case_insensitive(true)
        .build(["KO", "KO", "LWIN"]);
    let result = fac
        .search(
            "KWO KO LWIN",
            &SearchOptions::new()
                .threshold(0.6)
                .sorted()
                .non_overlapping(),
        )
        .unwrap();
    println!("Result: {result:#?}");
    assert!(
        result
            .iter()
            .any(|m| m.pattern.as_str() == "KO" && m.text == "KWO")
    );
}
#[test]
fn test_non_overlapping_regression_3() {
    let fac = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(1))
        .case_insensitive(true)
        .build(["AL", "WASEL", "AND", "BABEL", "GENERAL", "TRADING", "LLC"]);
    let result = fac
        .search(
            "AL WASL ANT BBEL GNERAL TRATING LC",
            &SearchOptions::new()
                .threshold(0.6)
                .sorted()
                .non_overlapping_unique(),
        )
        .unwrap();
    println!("Result: {result:#?}");
    assert!(
        result
            .iter()
            .any(|m| m.pattern.as_str() == "WASEL" && m.text == "WASL")
    );
    assert!(
        result
            .iter()
            .any(|m| m.pattern.as_str() == "BABEL" && m.text == "BBEL")
    );
}

#[test]
fn test_case_insensitive_ascii() {
    let engine = FuzzyAhoCorasickBuilder::new()
        .case_insensitive(true)
        .build(["world"]);
    let res = engine
        .search("HeLlO WoRlD", &SearchOptions::new().threshold(0.9).sorted())
        .unwrap();
    assert!(res.iter().any(|m| m.text.eq_ignore_ascii_case("world")));
}

#[test]
fn test_unicode_cyrillic() {
    let engine = FuzzyAhoCorasickBuilder::new()
        .case_insensitive(true)
        .build(["юрий"]);
    let res = engine
        .search(
            "ЮРИЙ ГАГАРИН",
            &SearchOptions::new().threshold(0.9).sorted(),
        )
        .unwrap();
    println!("{res:?}");
    assert!(res.iter().any(|m| m.text.to_lowercase() == "юрий"));

    let res = engine
        .segment_text("ЮРИЙГАГАРИН", &SearchOptions::new().threshold(0.9))
        .unwrap();
    println!("{res:?}");

    assert_eq!(res, "ЮРИЙ ГАГАРИН");
}

#[test]
fn test_exact_match() {
    let fac = make_engine();
    let result = fac
        .search(
            "saddamhussein",
            &SearchOptions::new().threshold(0.5).sorted(),
        )
        .unwrap();
    assert!(
        result
            .iter()
            .any(|m| m.pattern.as_str() == "saddam" && m.text == "saddam")
    );
    assert!(
        result
            .iter()
            .any(|m| m.pattern.as_str() == "hussein" && m.text == "hussein")
    );
}

#[test]
fn test_extra_letter() {
    let fac = make_engine();
    let result = fac
        .search(
            "saddammhussein",
            &SearchOptions::new().threshold(0.3).sorted(),
        )
        .unwrap();
    assert!(
        result
            .iter()
            .any(|m| m.pattern.as_str() == "saddam" && m.text == "saddam")
    );
}

#[test]
fn test_missing_letter() {
    let fac = make_engine();
    let result = fac
        .search("saddmhussin", &SearchOptions::new().threshold(0.3).sorted())
        .unwrap();
    println!("{result:?}");
    assert!(
        result
            .iter()
            .any(|m| m.pattern.as_str() == "saddam" && m.text == "saddm")
    );
}

#[test]
fn test_substitution() {
    let fac = make_engine();
    let result = fac
        .search(
            "saddamhuzein",
            &SearchOptions::new().threshold(0.2).sorted(),
        )
        .unwrap();
    assert!(
        result
            .iter()
            .any(|m| m.pattern.as_str() == "hussein" && m.text == "huzein")
    );
}

#[test]
fn test_swap() {
    let fac = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(2))
        .case_insensitive(true)
        .build(["ALI", "KONY"]);
    let result = fac
        .search(
            "ALIKOYN",
            &SearchOptions::new()
                .threshold(0.6)
                .sorted()
                .non_overlapping(),
        )
        .unwrap();
    assert!(
        result
            .iter()
            .any(|m| m.pattern.as_str() == "KONY" && m.text == "KOYN")
    );
}

#[test]
fn test_big() {
    let fac = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(1))
        .case_insensitive(true)
        .build(["tincidunt", "porta"]);
    let text = "Lorem ipsum dolor sit amet, consectetur adipiscing elit. Vestibulum eros ipsum, tincidutn eu metus ut, commodo accumsan mi. Vestibulum porta, orci nec ullamcorper posuere, eros tortor pharetra est, at porttitor mi leo a velit. Aenean sollicitudin mauris elit, ultricies congue dui vulputate in. In hac habitasse platea dictumst. Nam iaculis sagittis justo a condimentum. Curabitur sed rhoncus dolor. Lorem ipsum dolor sit amet, consectetur adipiscing elit. Vivamus egestas congue lorem, in convallis magna viverra quis. Maecenas fringilla mollis arcu quis maximus. Maecenas tincidunt semper vestibulum. Donec aliquet leo at molestie elementum. Nulla venenatis iaculis gravida. Phasellus at pulvinar odio. Etiam bibendum tempor purus at dignissim. Nam a turpis ante. Etiam imperdiet justo sit amet quam tristique porttitor. Cras ultrices tellus et dolor lobortis tempor. Suspendisse eu mi nec nisi sollicitudin pharetra. Proin imperdiet elementum ullamcorper. Nam imperdiet quis mi at vulputate. Vivamus pulvinar, quam et tempus sollicitudin, justo dolor venenatis lacus, sit amet dignissim ex quam ut est. Suspendisse feugiat libero a augue malesuada sagittis. Curabitur vel magna neque. Praesent eu nulla faucibus, egestas eros sit amet, elementum quam. Fusce porttitor et lacus vitae maximus. Ut viverra eu sem sed lobortis. Fusce feugiat vestibulum posuere. Integer erat mauris, tempor eu magna vitae, varius rutrum elit. Proin mattis, nunc at porta commodo, erat urna viverra ante, vitae feugiat velit dolor ac quam. Nulla semper elit in neque mollis molestie. Aenean a augue scelerisque, tincidunt odio ut, finibus erat. Integer feugiat eros ac dolor tempus, sed varius lectus ullamcorper. Orci varius natoque penatibus et magnis dis parturient montes, nascetur ridiculus mus.";
    let result = fac
        .search(
            text,
            &SearchOptions::new()
                .threshold(0.8)
                .sorted()
                .non_overlapping(),
        )
        .unwrap();
    assert!(result.iter().any(|x| x.text == "tincidutn"), "{result:?}");
    assert!(result.iter().any(|x| x.text == "tincidunt"), "{result:?}");
    assert!(result.iter().any(|x| x.text == "porta"), "{result:?}");
}

#[test]
fn test_overlap_vs_nonoverlap() {
    let engine = FuzzyAhoCorasickBuilder::new().build([("saddam", 1.0, 2), ("ddamhu", 1.0, 2)]);

    let matches = engine
        .search(
            "saddamddamhu",
            &SearchOptions::new().threshold(0.5).sorted(),
        )
        .unwrap();
    println!();
    println!("{:?}", matches[0]);
    println!();
    println!("{:?}", matches[1]);
    assert!(
        matches
            .iter()
            .any(|m| m.pattern.as_str() == "saddam" && m.text == "saddam")
    );
    assert!(
        matches
            .iter()
            .any(|m| m.pattern.as_str() == "ddamhu" && m.text == "ddamhu"),
        "{matches:?}"
    );

    let matches_nonoverlap = engine
        .search(
            "saddamhussein",
            &SearchOptions::new()
                .threshold(0.7)
                .sorted()
                .non_overlapping(),
        )
        .unwrap();
    assert_eq!(matches_nonoverlap.len(), 1, "{matches_nonoverlap:?}");

    let matches_nonoverlap_two = engine
        .search(
            "sadam ddamhu",
            &SearchOptions::new()
                .threshold(0.4)
                .sorted()
                .non_overlapping(),
        )
        .unwrap();
    assert_eq!(
        matches_nonoverlap_two.len(),
        2,
        "{matches_nonoverlap_two:?}"
    );
    assert!(
        matches_nonoverlap_two
            .iter()
            .any(|m| m.pattern.as_str() == "saddam" && m.text == "sadam"),
        "{matches_nonoverlap_two:?}"
    );
    assert!(
        matches_nonoverlap_two
            .iter()
            .any(|m| m.pattern.as_str() == "ddamhu" && m.text == "ddamhu"),
        "{matches_nonoverlap_two:?}"
    );
}

#[test]
fn test_adjustable_penalties() {
    let engine_strict = FuzzyAhoCorasickBuilder::new().build([("hussein", 1.0, 2)]);
    let strict = engine_strict
        .search("huzein", &SearchOptions::new().threshold(0.3).sorted())
        .unwrap();
    assert!(
        strict
            .iter()
            .any(|m| m.pattern.as_str() == "hussein" && m.text == "huzein")
    );

    let engine = FuzzyAhoCorasickBuilder::new()
        .penalties(
            FuzzyPenalties::default()
                .substitution(0.8)
                .insertion(0.95)
                .deletion(0.95),
        )
        .build([("hussein", 1.0, 3)]);
    let loose = engine
        .search("huzein", &SearchOptions::new().threshold(0.2).sorted())
        .unwrap();
    assert!(
        loose
            .iter()
            .any(|m| m.pattern.as_str() == "hussein" && m.text == "huzein")
    );
}

#[test]
fn test_regression_1() {
    let engine = FuzzyAhoCorasickBuilder::new()
        .case_insensitive(true)
        .build(["CO"]);

    let result = engine
        .search("CA", &SearchOptions::new().threshold(0.8).sorted())
        .unwrap();
    println!("{result:?}");
    assert_eq!(result.iter().count(), 0);
}

#[test]
fn test_regression_2() {
    let engine = FuzzyAhoCorasickBuilder::new()
        .build([Pattern::from("TOLA").fuzzy(FuzzyLimits::new().edits(2))]);

    let result = engine
        .search(
            "TOL",
            &SearchOptions::new()
                .threshold(0.5)
                .sorted()
                .non_overlapping(),
        )
        .unwrap();
    println!("\nResult: {result:?}");
    assert!(result.iter().any(|x| x.text == "TOL"));
}

#[test]
fn test_segment_text() {
    let engine = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(3))
        .build(["saddam", "hussein"]);
    assert_eq!(
        engine
            .segment_text("sadamhusein", &SearchOptions::new().threshold(0.8))
            .unwrap(),
        "sadam husein"
    );
    assert_eq!(
        engine
            .segment_text("sadamhuseinaltikriti", &SearchOptions::new().threshold(0.8))
            .unwrap(),
        "sadam husein altikriti"
    );
}

#[test]
fn test_segment_readme() {
    let engine = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(1))
        .build(["input", "more"]);
    let matches = engine
        .search(
            "someinptandm0re",
            &SearchOptions::new()
                .threshold(0.75)
                .sorted()
                .non_overlapping(),
        )
        .unwrap();
    let segmented_text = matches.segment_text();
    assert_eq!(segmented_text, "some inpt and m0re");
}

#[test]
fn test_segment_name() {
    let engine = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(3))
        .build(["SHANE", "DOMINIC", "CRAWFORD"]);
    assert_eq!(
        engine
            .segment_text(
                "SHANEDOM INICCRAWFORD",
                &SearchOptions::new().threshold(0.8)
            )
            .unwrap(),
        "SHANE DOM INIC CRAWFORD"
    );
}

#[test]
fn test_segment_text2() {
    let engine = FuzzyAhoCorasickBuilder::new()
        .case_insensitive(true)
        .build(["HASAN", "JAMAL", "HUSSEIN", "ZEINIYE"]);
    assert_eq!(
        engine
            .segment_text(
                "ZEINIYEHussEINHASaNJAMAL",
                &SearchOptions::new().threshold(0.8)
            )
            .unwrap(),
        "ZEINIYE HussEIN HASaN JAMAL"
    );
}

#[test]
fn test_fail() {
    let engine = FuzzyAhoCorasickBuilder::new().build(["saddam", "hussein"]);
    assert_eq!(
        engine
            .segment_text("sadam husein", &SearchOptions::new().threshold(0.8))
            .unwrap(),
        "sadam husein"
    );
}

#[test]
fn test_fuzzy_replace() {
    let source = "PUBLIC JOINT STOCK COMPANY GAZPROM";
    let result = FuzzyAhoCorasickBuilder::new()
        .case_insensitive(true)
        .build_replacer([
            ("PUBLIC JOINT STOCK COMPANY", "PJSC"),
            ("PUBLIC JOINT STOCK", "PJSC"),
            ("LIMITED LIABILITY COMPANY", "LLC"),
            ("LIMITED LIABILITY", "LLC"),
        ])
        .replace(source, &SearchOptions::new().threshold(0.8))
        .unwrap();
    assert_eq!(result, "PJSC GAZPROM");
}

#[test]
fn test_fuzzy_replace_fn() {
    assert_eq!(
        FuzzyAhoCorasickBuilder::new()
            .case_insensitive(true)
            .build(["hair", "bear", "wuzzy"])
            .replace(
                "Fuzzy Wuzzy was a hair. Fuzzy Wuzzy had no bear.",
                &SearchOptions::new().threshold(0.8),
                |m| {
                    match m.text {
                        "bear" => Some("hair"),
                        "hair" => Some("bear"),
                        _ => None,
                    }
                },
            )
            .unwrap(),
        "Fuzzy Wuzzy was a bear. Fuzzy Wuzzy had no hair."
    );
}

#[test]
fn test_longer_match_preference() {
    let engine = FuzzyAhoCorasickBuilder::new().build(["JOINT STOCK COMPANY", "STOCK"]);
    let result = engine
        .search(
            "JOINT STOCK COMPANY GAZPROM",
            &SearchOptions::new()
                .threshold(0.8)
                .sorted()
                .non_overlapping(),
        )
        .unwrap();
    assert!(
        result
            .iter()
            .any(|m| m.pattern.as_str() == "JOINT STOCK COMPANY")
    );
    assert!(!result.iter().any(|m| m.pattern.as_str() == "STOCK"));
}

#[test]
fn test_regression_0() {
    let engine = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(2).substitutions(1))
        .case_insensitive(true)
        .build(["zavod"]);

    let result = engine
        .search(
            "NARODNY",
            &SearchOptions::new()
                .threshold(0.8)
                .sorted()
                .non_overlapping(),
        )
        .unwrap();
    assert!(result.is_empty());
}

#[test]
fn test_readme() {
    let replacer = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().substitutions(1))
        .case_insensitive(true)
        .build_replacer([("foo", "bar"), ("baz", "qux")]);

    let out = replacer
        .replace("fo0 and BAZ!", &SearchOptions::new().threshold(0.7))
        .unwrap();
    assert_eq!(out, "bar and qux!");
}

#[test]
fn test_country() {
    let replacer = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(5))
        .case_insensitive(true)
        .build_replacer([("CZECHOSLOVAKIA", "SERBIA")]);

    let out = replacer
        .replace("CHEKHOSLOVAKIA", &SearchOptions::new().threshold(0.7))
        .unwrap();
    assert_eq!(out, "SERBIA");
}

#[test]
fn test_strip_prefix() {
    assert_eq!(
        FuzzyAhoCorasickBuilder::new()
            .fuzzy(FuzzyLimits::new().edits(1))
            .case_insensitive(true)
            .build(["LOREM", "IPSUM"])
            .strip_prefix("LrEM ISuM Lorm ZZZ", &SearchOptions::new().threshold(0.8))
            .unwrap(),
        "ZZZ"
    );
}

#[test]
fn test_strip_postfix() {
    assert_eq!(
        FuzzyAhoCorasickBuilder::new()
            .fuzzy(FuzzyLimits::new().edits(1))
            .case_insensitive(true)
            .build(["LOREM", "IPSUM"])
            .strip_suffix("ZZZ LrEM ISuM Lorm", &SearchOptions::new().threshold(0.8))
            .unwrap(),
        "ZZZ"
    );
}
#[test]
fn test_split() {
    assert_eq!(
        FuzzyAhoCorasickBuilder::new()
            .fuzzy(FuzzyLimits::new().edits(1))
            .case_insensitive(true)
            .build(["LOREM", "IPSUM"])
            .split("ZZZLrEMISuMAAA", &SearchOptions::new().threshold(0.8))
            .unwrap()
            .collect::<Vec<_>>(),
        ["ZZZ", "AAA"]
    );
}

#[test]
fn test_beam_search() {
    // Test that beam search still finds matches (may find fewer with very small beam)
    let engine_no_beam = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(2))
        .case_insensitive(true)
        .build(["saddam", "hussein"]);

    let engine_with_beam = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(2))
        .case_insensitive(true)
        .beam_width(100)
        .build(["saddam", "hussein"]);

    let text = "saddamhusein";

    let results_no_beam = engine_no_beam
        .search(
            text,
            &SearchOptions::new()
                .threshold(0.7)
                .sorted()
                .non_overlapping(),
        )
        .unwrap();
    let results_with_beam = engine_with_beam
        .search(
            text,
            &SearchOptions::new()
                .threshold(0.7)
                .sorted()
                .non_overlapping(),
        )
        .unwrap();

    // Both should find matches
    assert!(!results_no_beam.is_empty(), "No beam should find matches");
    assert!(
        !results_with_beam.is_empty(),
        "Beam search should also find matches"
    );

    // Check that beam search found the key patterns
    assert!(
        results_with_beam
            .iter()
            .any(|m| m.pattern.as_str() == "saddam")
    );
}

#[test]
fn test_truncated_walijan() {
    // Pattern = "WALIJAN" (7 chars), Haystack = "alijan" (6 chars)
    // Need 1 deletion at the start to match
    let engine = FuzzyAhoCorasickBuilder::new()
        .case_insensitive(true)
        .build([Pattern::from("WALIJAN").fuzzy(FuzzyLimits::new().edits(3))]);

    let result = engine
        .search("alijan", &SearchOptions::new().threshold(0.7).sorted())
        .unwrap();
    println!("\nResult for alijan: {result:?}");

    // This should find WALIJAN with text="alijan"
    assert!(
        result.iter().any(|m| m.pattern.as_str() == "WALIJAN"),
        "Should find WALIJAN in 'alijan' with deletions. Results: {result:?}"
    );
}

#[test]
fn test_truncated_short() {
    // Pattern = "TOLA" (4 chars), Haystack = "OLA" (3 chars)
    // Need 1 deletion at the start to match
    let engine = FuzzyAhoCorasickBuilder::new()
        .case_insensitive(true)
        .build([Pattern::from("TOLA").fuzzy(FuzzyLimits::new().edits(2))]);

    let result = engine
        .search("OLA", &SearchOptions::new().threshold(0.5).sorted())
        .unwrap();
    println!("\nResult for OLA: {result:?}");

    assert!(
        result.iter().any(|m| m.text == "OLA"),
        "Should find TOLA in 'OLA' with deletion. Results: {result:?}"
    );
}

#[test]
fn test_truncated_with_global_limits() {
    // Use GLOBAL limits instead of pattern-specific limits
    let engine = FuzzyAhoCorasickBuilder::new()
        .case_insensitive(true)
        .fuzzy(FuzzyLimits::new().edits(2)) // Global limits
        .build(["TOLA"]);

    let result = engine
        .search("OLA", &SearchOptions::new().threshold(0.5).sorted())
        .unwrap();
    println!("\nResult for OLA with global limits: {result:?}");

    assert!(
        result.iter().any(|m| m.text == "OLA"),
        "Should find TOLA in 'OLA' with global limits. Results: {result:?}"
    );
}

#[test]
fn test_truncated_walijan_with_global_limits() {
    // Use GLOBAL limits for WALIJAN
    let engine = FuzzyAhoCorasickBuilder::new()
        .case_insensitive(true)
        .fuzzy(FuzzyLimits::new().edits(3)) // Global limits
        .build(["WALIJAN"]);

    let result = engine
        .search("alijan", &SearchOptions::new().threshold(0.7).sorted())
        .unwrap();
    println!("\nResult for alijan with global limits: {result:?}");

    assert!(
        result.iter().any(|m| m.pattern.as_str() == "WALIJAN"),
        "Should find WALIJAN in 'alijan' with global limits. Results: {result:?}"
    );
}

#[test]
fn test_phonetic_td_substitution() {
    // Test T↔D phonetic substitution: "Tjamel" should match "DJAMEL"
    let engine = FuzzyAhoCorasickBuilder::new()
        .case_insensitive(true)
        .build([Pattern::from("DJAMEL").fuzzy(FuzzyLimits::new().edits(3))]);

    let result = engine
        .search("Tjamel", &SearchOptions::new().threshold(0.5).sorted())
        .unwrap();
    println!("\nResult for 'Tjamel' vs 'DJAMEL' (0.5): {result:?}");

    let result2 = engine
        .search("Tjamel", &SearchOptions::new().threshold(0.7).sorted())
        .unwrap();
    println!("Result for 'Tjamel' vs 'DJAMEL' (0.7): {result2:?}");

    // Calculate expected similarity:
    // Pattern: DJAMEL (6 chars)
    // Query: Tjamel
    // T↔D substitution: consonant-consonant similarity = 0.4, penalty = 1.43 * (1 - 0.4) = 0.858
    // Similarity = (6 - 0.858) / 6 = 0.857

    assert!(
        result.iter().any(|m| m.pattern.as_str() == "DJAMEL"),
        "Should find DJAMEL in 'Tjamel' with T↔D substitution. Results: {result:?}"
    );
}

#[test]
fn test_missing_middle_char() {
    // "Mmir" should match "MOMIR" (missing 'O')
    let engine = FuzzyAhoCorasickBuilder::new()
        .case_insensitive(true)
        .build([Pattern::from("MOMIR").fuzzy(FuzzyLimits::new().edits(3))]);

    let result = engine
        .search("Mmir", &SearchOptions::new().threshold(0.5).sorted())
        .unwrap();
    println!("\nResult for 'Mmir' vs 'MOMIR' (0.5): {result:?}");

    let result2 = engine
        .search("Mmir", &SearchOptions::new().threshold(0.7).sorted())
        .unwrap();
    println!("Result for 'Mmir' vs 'MOMIR' (0.7): {result2:?}");

    // For 5-char pattern with 1 deletion at position 2:
    // similarity = (5 - 0.91) / 5 = 0.818
    assert!(
        result.iter().any(|m| m.pattern.as_str() == "MOMIR"),
        "Should find MOMIR in 'Mmir'. Results: {result:?}"
    );
}

#[test]
fn test_siic_simic() {
    // "SIIC" (4 chars) should match "SIMIC" (5 chars) - missing 'M'
    let engine = FuzzyAhoCorasickBuilder::new()
        .case_insensitive(true)
        .build([Pattern::from("SIMIC").fuzzy(FuzzyLimits::new().edits(3))]);

    let result = engine
        .search("SIIC", &SearchOptions::new().threshold(0.7).sorted())
        .unwrap();
    println!("\nResult for 'SIIC' vs 'SIMIC': {result:?}");
}

#[test]
fn test_aminulah_aminullah() {
    // "Aminulah" should match "AMINULLAH" - missing 'L'
    let engine = FuzzyAhoCorasickBuilder::new()
        .case_insensitive(true)
        .build([Pattern::from("AMINULLAH").fuzzy(FuzzyLimits::new().edits(3))]);

    let result = engine
        .search("Aminulah", &SearchOptions::new().threshold(0.7).sorted())
        .unwrap();
    println!("\nResult for 'Aminulah' vs 'AMINULLAH': {result:?}");
}

#[test]
fn test_jaar_jafar() {
    // "Jaar" should match "JAFAR" - missing 'F'
    let engine = FuzzyAhoCorasickBuilder::new()
        .case_insensitive(true)
        .build([Pattern::from("JAFAR").fuzzy(FuzzyLimits::new().edits(3))]);

    let result = engine
        .search("Jaar", &SearchOptions::new().threshold(0.7).sorted())
        .unwrap();
    println!("\nResult for 'Jaar' vs 'JAFAR': {result:?}");
}

#[test]
fn test_aminullah_aminulah() {
    let engine = FuzzyAhoCorasickBuilder::new()
        .case_insensitive(true)
        .build([Pattern::from("AMINULLAH").fuzzy(FuzzyLimits::new().edits(3))]);

    let result = engine
        .search("Aminulah", &SearchOptions::new().threshold(0.7).sorted())
        .unwrap();
    println!("Result for 'Aminulah' vs 'AMINULLAH': {result:?}");
    assert!(!result.inner.is_empty(), "AMINULLAH should match Aminulah");
}

/// Regression: searching a long token against fuzzy patterns that allow insertions and
/// deletions used to explode combinatorially (no state dedup), consuming tens of GB and
/// dozens of seconds for a single ~29-char word. With state deduplication it must complete
/// near-instantly. See amlsearch issue: "Russische ... Ruckversicherungsgesellschaft JSC" OOM.
#[test]
fn test_long_token_no_blowup_regression() {
    // Mirror the real-world entity automaton: a mix of short and long patterns, each fuzzy
    // with the same generous limits that triggered the blow-up.
    let limits = FuzzyLimits::new()
        .edits(3)
        .substitutions(1)
        .deletions(2)
        .insertions(2)
        .swaps(0);
    let patterns = [
        "SA",
        "LES",
        "CO",
        "JSC",
        "LTD",
        "BANK",
        "GROUP",
        "COMPANY",
        "CORPORATION",
        "JOINT STOCK COMPANY",
        "FEDERAL STATE BUDGETARY INSTITUTION OF SCIENCE",
    ]
    .into_iter()
    .map(|p| Pattern::from(p.to_owned()).fuzzy(limits.clone()));

    let engine = FuzzyAhoCorasickBuilder::new()
        .case_insensitive(true)
        .build(patterns);

    let haystack = "RUSSISCHE NATIONALE RUCKVERSICHERUNGSGESELLSCHAFT JSC";
    let start = std::time::Instant::now();
    let result = engine
        .search(haystack, &SearchOptions::new().threshold(0.8).greedy())
        .unwrap();
    let elapsed = start.elapsed();

    println!("elapsed={elapsed:?} matches={}", result.inner.len());
    // Before the dedup fix this took ~20s+ and allocated tens of GB. A generous ceiling well
    // below that pathological behaviour while tolerating slow CI.
    assert!(
        elapsed < std::time::Duration::from_secs(2),
        "long-token fuzzy search took {elapsed:?} — state-dedup regression"
    );
    // Correctness sanity: the trailing exact "JSC" token must still be found.
    assert!(
        result.iter().any(|m| m.pattern.as_str() == "JSC"),
        "expected the JSC token to match"
    );
}

#[test]
fn test_auto_beam_exact_below_budget_and_bounded_above() {
    // A budget far above what any small search reaches: auto_beam must never engage, so results are
    // byte-for-byte identical to the unlimited search.
    let patterns = [
        "saddam",
        "hussein",
        "tincidunt",
        "porta",
        "vestibulum",
        "accumsan",
    ];
    let text = "this is a saddamhu example with multiple saddam and tincidutn matches";
    let exact = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(2))
        .case_insensitive(true)
        .build(patterns);
    let huge_budget = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(2))
        .case_insensitive(true)
        .auto_beam(usize::MAX, 8)
        .build(patterns);
    assert_eq!(
        exact
            .search(text, &SearchOptions::new().threshold(0.6).sorted())
            .unwrap()
            .inner,
        huge_budget
            .search(text, &SearchOptions::new().threshold(0.6).sorted())
            .unwrap()
            .inner,
        "auto_beam must be exact when the budget is never reached"
    );

    // A tiny budget forces the beam on almost immediately; the obvious high-similarity matches must
    // still be found (the beam keeps the lowest-penalty candidates).
    let beamed = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(2))
        .case_insensitive(true)
        .auto_beam(1, 16)
        .build(patterns);
    let matched: Vec<&str> = beamed
        .search(text, &SearchOptions::new().threshold(0.6).sorted())
        .unwrap()
        .iter()
        .map(|m| m.pattern.as_str())
        .collect();
    assert!(
        matched.contains(&"saddam"),
        "expected saddam, got {matched:?}"
    );
}

#[test]
fn test_multi_char_mapping_bidirectional() {
    // "æ" <-> "ae" applies in both directions and, at score 1.0, yields a perfect-quality match
    // (it still counts as one substitution).
    let ae = FuzzyAhoCorasickBuilder::new()
        .case_insensitive(true)
        .fuzzy(FuzzyLimits::new().edits(1))
        .mapping("æ", "ae")
        .build(["encyclopaedia"]);
    let m = ae
        .search(
            "encyclopædia",
            &SearchOptions::new().threshold(0.95).sorted(),
        )
        .unwrap();
    assert_eq!(
        m.len(),
        1,
        "æ in the haystack should match the 'ae' pattern"
    );
    assert_eq!(m[0].substitutions, 1);
    assert!(
        m[0].similarity > 0.999,
        "score-1.0 mapping should be penalty-free"
    );

    let ea = FuzzyAhoCorasickBuilder::new()
        .case_insensitive(true)
        .fuzzy(FuzzyLimits::new().edits(1))
        .mapping("æ", "ae")
        .build(["encyclopædia"]);
    assert_eq!(
        ea.search(
            "encyclopaedia",
            &SearchOptions::new().threshold(0.95).sorted()
        )
        .unwrap()
        .len(),
        1,
        "'ae' in the haystack should match the 'æ' pattern"
    );
}

#[test]
fn test_multi_char_mapping_many_to_one() {
    // "ks" <-> "x", covering both the 2->1 and 1->2 grapheme directions.
    let mk = |patterns: [&str; 1]| {
        FuzzyAhoCorasickBuilder::new()
            .case_insensitive(true)
            .fuzzy(FuzzyLimits::new().edits(1))
            .mapping("ks", "x")
            .build(patterns)
    };
    assert_eq!(
        mk(["alexandr"])
            .search("aleksandr", &SearchOptions::new().threshold(0.95).sorted())
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        mk(["aleksandr"])
            .search("alexandr", &SearchOptions::new().threshold(0.95).sorted())
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn test_multi_char_mapping_counts_as_edit() {
    // Consistent with single-character substitutions: a mapping consumes the edit budget.
    let build = |edits| {
        FuzzyAhoCorasickBuilder::new()
            .case_insensitive(true)
            .fuzzy(FuzzyLimits::new().edits(edits))
            .mapping("ß", "ss")
            .build(["strasse"])
    };
    assert!(
        build(0u8)
            .search("straße", &SearchOptions::new().threshold(0.9).sorted())
            .unwrap()
            .is_empty(),
        "with edits(0) the mapping must be rejected, like any substitution"
    );
    assert_eq!(
        build(1u8)
            .search("straße", &SearchOptions::new().threshold(0.9).sorted())
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn test_multi_char_mapping_scored_penalty() {
    let exact = FuzzyAhoCorasickBuilder::new()
        .case_insensitive(true)
        .fuzzy(FuzzyLimits::new().edits(1))
        .mapping("ks", "x")
        .build(["alexandr"]);
    let scored = FuzzyAhoCorasickBuilder::new()
        .case_insensitive(true)
        .fuzzy(FuzzyLimits::new().edits(1))
        .mapping_scored("ks", "x", 0.8)
        .build(["alexandr"]);
    let se = exact
        .search("aleksandr", &SearchOptions::new().threshold(0.5).sorted())
        .unwrap()[0]
        .similarity;
    let ss = scored
        .search("aleksandr", &SearchOptions::new().threshold(0.5).sorted())
        .unwrap()[0]
        .similarity;
    assert!(se > 0.999, "score 1.0 is penalty-free (got {se})");
    assert!(
        ss < se,
        "a scored (<1.0) mapping must lower the similarity (got {ss} vs {se})"
    );
}

#[test]
fn test_no_mapping_is_unaffected() {
    // Without a mapping, 'æ' is unrelated to "ae" and must not match.
    let e = FuzzyAhoCorasickBuilder::new()
        .case_insensitive(true)
        .fuzzy(FuzzyLimits::new().edits(1))
        .build(["encyclopaedia"]);
    assert!(
        e.search(
            "encyclopædia",
            &SearchOptions::new().threshold(0.9).sorted()
        )
        .unwrap()
        .is_empty()
    );
}

#[test]
fn test_streaming_apis_match_whole_input() {
    // A >512 KiB input exercises several 256 KiB windows (incl. boundary-spanning needles). Needles
    // are separated by filler that cannot fuzzy-match "needle", so per-window and whole-input
    // non-overlapping selection agree and results can be compared directly.
    let engine = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(1))
        .case_insensitive(true)
        .build(["needle"]);
    let filler = "the quick brown fox ".repeat(50);
    let mut input = String::new();
    while input.len() < 600_000 {
        input.push_str(&filler);
        input.push_str("needle ");
    }

    // Ground truth: search the whole thing in one shot (input is < 4 GiB).
    let mut truth: Vec<(u64, u64, usize)> = engine
        .search(
            &input,
            &SearchOptions::new()
                .threshold(0.8)
                .sorted()
                .non_overlapping(),
        )
        .unwrap()
        .iter()
        .map(|m| (m.start as u64, m.end as u64, m.pattern_index))
        .collect();
    truth.sort_unstable();
    assert!(
        truth.len() > 300,
        "expected many needles across several windows"
    );

    let collect_sorted = |mut v: Vec<(u64, u64, usize)>| {
        v.sort_unstable();
        v
    };

    // 1) callback
    let mut cb = Vec::new();
    engine
        .search_stream(input.as_bytes(), 0.8, |m| {
            cb.push((m.start, m.end, m.pattern_index));
        })
        .unwrap();
    assert_eq!(
        collect_sorted(cb),
        truth,
        "search_stream must equal whole-input search"
    );

    // 2) iterator
    let it: Vec<_> = engine
        .stream_matches(input.as_bytes(), 0.8)
        .map(Result::unwrap)
        .map(|m| (m.start, m.end, m.pattern_index))
        .collect();
    assert_eq!(
        collect_sorted(it),
        truth,
        "stream_matches must equal whole-input search"
    );

    // 3) parallel
    let mut par = Vec::new();
    engine
        .search_stream_parallel(input.as_bytes(), 0.8, 4, |m| {
            par.push((m.start, m.end, m.pattern_index));
        })
        .unwrap();
    assert_eq!(
        collect_sorted(par),
        truth,
        "parallel stream must equal whole-input search"
    );

    // Offsets/text are consistent with the source.
    engine
        .search_stream(input.as_bytes(), 0.8, |m| {
            assert_eq!(&input[m.start as usize..m.end as usize], m.text);
        })
        .unwrap();
}

#[test]
fn test_streaming_empty_input() {
    let engine = FuzzyAhoCorasickBuilder::new().build(["x"]);
    let mut hits = 0;
    let n = engine.search_stream(&b""[..], 0.8, |_| hits += 1).unwrap();
    assert_eq!((hits, n), (0, 0));
}

#[test]
fn test_replace_stream_small_cases() {
    let engine = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(1))
        .case_insensitive(true)
        .build(["needle"]);

    let run = |input: &str| {
        let mut out = Vec::new();
        let n = engine
            .replace_stream(input.as_bytes(), &mut out, 0.8, |_m| Some("X"))
            .unwrap();
        let s = String::from_utf8(out).unwrap();
        assert_eq!(n as usize, s.len(), "returned byte count must match output");
        s
    };

    // Verbatim before/after, at the start, at the end, back-to-back, and a fuzzy hit.
    assert_eq!(run("a needle b"), "a X b");
    assert_eq!(run("needle b"), "X b");
    assert_eq!(run("a needle"), "a X");
    assert_eq!(run("needle needle"), "X X");
    assert_eq!(run("a neeedle b"), "a X b"); // one insertion
    assert_eq!(run("nothing here"), "nothing here");

    // `None` keeps the original span.
    let mut out = Vec::new();
    engine
        .replace_stream("a needle b".as_bytes(), &mut out, 0.8, |_m| None::<&str>)
        .unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), "a needle b");
}

#[test]
fn test_replace_stream_matches_whole_input() {
    // Mirrors `test_streaming_apis_match_whole_input`: a >600 KiB input spanning several windows,
    // with needles separated by filler that cannot fuzzy-match, so per-window and whole-input
    // non-overlapping selection agree and streaming replace must equal whole-input replace.
    let engine = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(1))
        .case_insensitive(true)
        .build(["needle"]);
    let filler = "the quick brown fox ".repeat(50);
    let mut input = String::new();
    while input.len() < 600_000 {
        input.push_str(&filler);
        input.push_str("needle ");
    }

    let truth = engine
        .replace(&input, &SearchOptions::new().threshold(0.8), |m| {
            Some(format!("<{}>", m.pattern_index))
        })
        .unwrap();

    let mut out = Vec::new();
    let n = engine
        .replace_stream(input.as_bytes(), &mut out, 0.8, |m| {
            Some(format!("<{}>", m.pattern_index))
        })
        .unwrap();
    let streamed = String::from_utf8(out).unwrap();
    assert_eq!(n as usize, streamed.len());
    assert_eq!(
        streamed, truth,
        "streaming replace must equal whole-input replace"
    );
    assert!(
        streamed.contains("<0>"),
        "expected replacements to be applied"
    );

    // Parallel replace must produce byte-identical output (assembled in stream order).
    let mut par_out = Vec::new();
    let np = engine
        .replace_stream_parallel(input.as_bytes(), &mut par_out, 4, 0.8, |m| {
            Some(format!("<{}>", m.pattern_index))
        })
        .unwrap();
    let par = String::from_utf8(par_out).unwrap();
    assert_eq!(np as usize, par.len());
    assert_eq!(
        par, truth,
        "parallel streaming replace must equal whole-input replace"
    );
}

#[test]
fn test_replace_stream_parallel_small_cases() {
    let engine = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(1))
        .case_insensitive(true)
        .build(["needle"]);

    // Even with 1 window and 8 threads, output order and bytes must be exact.
    let run = |input: &str, threads: usize| {
        let mut out = Vec::new();
        engine
            .replace_stream_parallel(input.as_bytes(), &mut out, threads, 0.8, |_m| Some("X"))
            .unwrap();
        String::from_utf8(out).unwrap()
    };
    assert_eq!(run("a needle b", 8), "a X b");
    assert_eq!(run("needle needle", 4), "X X");
    assert_eq!(run("a neeedle b", 2), "a X b");
    assert_eq!(run("nothing here", 4), "nothing here");
    assert_eq!(run("", 4), "");
}

#[test]
fn test_fuzzy_replacer_replace_stream() {
    let replacer = FuzzyAhoCorasickBuilder::new()
        .case_insensitive(true)
        .fuzzy(FuzzyLimits::new().edits(1))
        .build_replacer([("hello", "hi"), ("world", "earth")]);

    let mut out = Vec::new();
    replacer
        .replace_stream("hell0 w0rld!".as_bytes(), &mut out, 0.8)
        .unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), "hi earth!");
}

#[test]
fn test_min_symbol_similarity_floor() {
    // "vxstibulum" matches "vestibulum" via one e->x substitution. That pair has zero similarity
    // (vowel vs consonant), so the additive model still accepts it in a long pattern...
    let no_floor = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(1))
        .case_insensitive(true)
        .build(["vestibulum"]);
    assert_eq!(
        no_floor
            .search(
                "vxstibulum",
                &SearchOptions::new()
                    .threshold(0.8)
                    .sorted()
                    .non_overlapping()
            )
            .unwrap()
            .len(),
        1
    );

    // ...but a floor rejects the weakest-link substitution outright.
    let floored = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(1))
        .case_insensitive(true)
        .min_symbol_similarity(0.3)
        .build(["vestibulum"]);
    assert!(
        floored
            .search(
                "vxstibulum",
                &SearchOptions::new()
                    .threshold(0.8)
                    .sorted()
                    .non_overlapping()
            )
            .unwrap()
            .is_empty()
    );

    // A substitution above the floor (u<->o, similarity 0.6) is still accepted; exact still matches.
    assert_eq!(
        floored
            .search(
                "vestibulom",
                &SearchOptions::new()
                    .threshold(0.8)
                    .sorted()
                    .non_overlapping()
            )
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        floored
            .search(
                "vestibulum",
                &SearchOptions::new()
                    .threshold(0.8)
                    .sorted()
                    .non_overlapping()
            )
            .unwrap()
            .len(),
        1
    );
}

/// Verify that search results are deterministic (bit-for-bit identical) across repeated calls.
///
/// The algorithm uses `FxHashMap` (no random seed) and `sort_unstable_by` with total orderings,
/// so the same input should always produce the same output. This test runs multiple searches
/// on the same engine + haystack and asserts the match lists are identical.
#[test]
fn test_deterministic_search() {
    // Build a larger engine with multiple patterns and edit budgets
    let engine = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(2))
        .case_insensitive(true)
        .build(["hello", "world", "help", "held", "shell", "yellow"]);

    let haystacks = [
        "hello world",
        "helo world",   // substitution
        "helllo world", // insertion
        "hlelo world",  // transposition
        "hwllo world",  // deletion
        "She sells sea shells by the sea shore",
        "Why did the yellow bird help the shell?",
        "A quick brown fox jumps over the lazy dog", // no matches
    ];

    for &haystack in &haystacks {
        // Run each search variant multiple times
        for threshold in [0.5, 0.7, 0.9] {
            // search_unsorted
            let first = engine
                .search(haystack, &SearchOptions::new().threshold(threshold))
                .unwrap();
            for _ in 0..5 {
                let next = engine
                    .search(haystack, &SearchOptions::new().threshold(threshold))
                    .unwrap();
                assert_eq!(
                    first.inner, next.inner,
                    "search_unsorted determinism failure on {haystack:?} @ threshold={threshold}"
                );
            }

            // search (default_sort)
            let first = engine
                .search(
                    haystack,
                    &SearchOptions::new().threshold(threshold).sorted(),
                )
                .unwrap();
            for _ in 0..5 {
                let next = engine
                    .search(
                        haystack,
                        &SearchOptions::new().threshold(threshold).sorted(),
                    )
                    .unwrap();
                assert_eq!(
                    first.inner, next.inner,
                    "search determinism failure on {haystack:?} @ threshold={threshold}"
                );
            }

            // search_greedy
            let first = engine
                .search(
                    haystack,
                    &SearchOptions::new().threshold(threshold).greedy(),
                )
                .unwrap();
            for _ in 0..5 {
                let next = engine
                    .search(
                        haystack,
                        &SearchOptions::new().threshold(threshold).greedy(),
                    )
                    .unwrap();
                assert_eq!(
                    first.inner, next.inner,
                    "search_greedy determinism failure on {haystack:?} @ threshold={threshold}"
                );
            }

            // search_non_overlapping
            let first = engine
                .search(
                    haystack,
                    &SearchOptions::new()
                        .threshold(threshold)
                        .sorted()
                        .non_overlapping(),
                )
                .unwrap();
            for _ in 0..5 {
                let next = engine
                    .search(
                        haystack,
                        &SearchOptions::new()
                            .threshold(threshold)
                            .sorted()
                            .non_overlapping(),
                    )
                    .unwrap();
                assert_eq!(
                    first.inner, next.inner,
                    "search_non_overlapping determinism failure on {haystack:?} @ threshold={threshold}"
                );
            }
        }
    }
}

/// Same as above but with auto-beam to exercise the beam-pruning sort path.
#[test]
fn test_deterministic_search_beam() {
    let engine = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(4))
        .auto_beam(100, 500)
        .build([
            "hello",
            "world",
            "help",
            "held",
            "shell",
            "yellow",
            "algorithms",
            "automaton",
            "abbreviations",
        ]);

    let haystacks = [
        "hello world",
        "helo world",
        "She sells sea shells by the sea shore",
        "Why did the yellow bird help the shell?",
        "The quick brown fox jumps over the lazy dog",
        "algorithmic automata and abbreviated forms",
    ];

    for &haystack in &haystacks {
        for threshold in [0.5, 0.7] {
            let first = engine
                .search(haystack, &SearchOptions::new().threshold(threshold))
                .unwrap();
            for _ in 0..5 {
                let next = engine
                    .search(haystack, &SearchOptions::new().threshold(threshold))
                    .unwrap();
                assert_eq!(
                    first.inner, next.inner,
                    "beam search determinism failure on {haystack:?} @ threshold={threshold}"
                );
            }
        }
    }
}

/// Determinism with Unicode / multi-byte grapheme input (exercises the
/// `Vec<(usize, Cow<'_, str>)>` grapheme storage path and the
/// `gs_find_transition` `HashMap` fallback).
#[test]
fn test_deterministic_search_unicode() {
    let engine = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(2))
        .case_insensitive(true)
        .build(["café", "résumé", "naïve", "piñata", "jalapeño"]);

    let haystacks = [
        "J'aime le café",
        "Elle a un joli résumé",
        "Très naïve attitude",
        "La piñata est colorée",
        "Jalapeño poppers",
        "Café au lait avec du sucre",      // case-insensitive match
        "Un café noir et un résumé clair", // mixed
        "No matches here at all",          // no matches
        "Cafe without accent",             // substitution
        "resume without accent",           // multi-edit
    ];

    for &haystack in &haystacks {
        for threshold in [0.5, 0.7, 0.9] {
            let first = engine
                .search(haystack, &SearchOptions::new().threshold(threshold))
                .unwrap();
            for _ in 0..5 {
                let next = engine
                    .search(haystack, &SearchOptions::new().threshold(threshold))
                    .unwrap();
                assert_eq!(
                    first.inner, next.inner,
                    "unicode search_unsorted determinism failure on {haystack:?} @ threshold={threshold}"
                );
            }

            let first = engine
                .search(
                    haystack,
                    &SearchOptions::new().threshold(threshold).sorted(),
                )
                .unwrap();
            for _ in 0..5 {
                let next = engine
                    .search(
                        haystack,
                        &SearchOptions::new().threshold(threshold).sorted(),
                    )
                    .unwrap();
                assert_eq!(
                    first.inner, next.inner,
                    "unicode search determinism failure on {haystack:?} @ threshold={threshold}"
                );
            }

            let first = engine
                .search(
                    haystack,
                    &SearchOptions::new()
                        .threshold(threshold)
                        .sorted()
                        .non_overlapping(),
                )
                .unwrap();
            for _ in 0..5 {
                let next = engine
                    .search(
                        haystack,
                        &SearchOptions::new()
                            .threshold(threshold)
                            .sorted()
                            .non_overlapping(),
                    )
                    .unwrap();
                assert_eq!(
                    first.inner, next.inner,
                    "unicode search_non_overlapping determinism failure on {haystack:?} @ threshold={threshold}"
                );
            }
        }
    }
}

/// Determinism with the bit-parallel prefilter (exercises the prefilter code path).
#[test]
fn test_deterministic_search_prefilter() {
    let engine = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(1))
        .case_insensitive(true)
        .build(["hello", "world", "help", "shell", "yellow"]);

    let haystacks = [
        "hello world",
        "helo world",
        "She sells sea shells by the sea shore",
        "Why did the yellow bird help the shell?",
        "A quick brown fox jumps over the lazy dog",
    ];

    let prefiltered = engine.with_prefilter();
    for &haystack in &haystacks {
        for threshold in [0.5, 0.7, 0.9] {
            // Verify the prefilter is self-deterministic
            let first = prefiltered
                .search(haystack, &SearchOptions::new().threshold(threshold))
                .unwrap();
            for _ in 0..5 {
                let next = prefiltered
                    .search(haystack, &SearchOptions::new().threshold(threshold))
                    .unwrap();
                assert_eq!(
                    first.inner, next.inner,
                    "prefilter determinism failure on {haystack:?} @ threshold={threshold}"
                );
            }
            let first = prefiltered
                .search(
                    haystack,
                    &SearchOptions::new().threshold(threshold).sorted(),
                )
                .unwrap();
            for _ in 0..5 {
                let next = prefiltered
                    .search(
                        haystack,
                        &SearchOptions::new().threshold(threshold).sorted(),
                    )
                    .unwrap();
                assert_eq!(
                    first.inner, next.inner,
                    "prefilter search determinism failure on {haystack:?} @ threshold={threshold}"
                );
            }
        }
    }
}

/// Determinism for stream search and replacement.
#[test]
fn test_deterministic_stream() {
    use crate::FuzzyAhoCorasickBuilder;

    let engine = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(1))
        .case_insensitive(true)
        .build(["hello", "world"]);

    let haystack = "hello world hello world";

    // stream_search — callback-based, collects into Vec via a callback
    let collect = |m: crate::StreamMatch| Some(format!("{}:{}", m.start, m.end));
    let mut first = Vec::new();
    let mut cb = |m: crate::StreamMatch| {
        first.push(collect(m));
    };
    engine
        .search_stream(haystack.as_bytes(), 0.7, &mut cb)
        .unwrap();
    for _ in 0..5 {
        let mut next = Vec::new();
        let mut cb = |m: crate::StreamMatch| {
            next.push(collect(m));
        };
        engine
            .search_stream(haystack.as_bytes(), 0.7, &mut cb)
            .unwrap();
        assert_eq!(first, next, "stream_search determinism failure");
    }

    // stream_matches
    let first: Vec<_> = engine
        .stream_matches(haystack.as_bytes(), 0.7)
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    for _ in 0..5 {
        let next: Vec<_> = engine
            .stream_matches(haystack.as_bytes(), 0.7)
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(first, next, "stream_matches determinism failure");
    }

    // replace_stream
    let mut out = Vec::new();
    let first = engine
        .replace_stream(haystack.as_bytes(), &mut out, 0.7, |m| {
            Some(m.text.to_uppercase())
        })
        .unwrap();
    let first_str = String::from_utf8(out).unwrap();
    for _ in 0..5 {
        let mut out = Vec::new();
        let next = engine
            .replace_stream(haystack.as_bytes(), &mut out, 0.7, |m| {
                Some(m.text.to_uppercase())
            })
            .unwrap();
        let next_str = String::from_utf8(out).unwrap();
        assert_eq!(first_str, next_str, "replace_stream determinism failure");
        assert_eq!(first, next, "replace_stream byte count determinism failure");
    }
}

/* -------------------------------------------------------------------------
 *  Exact-search fast path (single-pass Aho-Corasick)
 * ---------------------------------------------------------------------- */

/// The exact search is a single-pass Aho-Corasick scan rather than a BFS restarted per start
/// position. It must report each pattern at its own span: a pattern that is a suffix of a longer
/// match is *not* a match for the whole longer text.
#[test]
fn exact_search_reports_true_spans_for_suffix_patterns() {
    let fac = FuzzyAhoCorasickBuilder::new().build(["abcd", "cd"]);
    let found = fac.search("abcd", &SearchOptions::new()).unwrap();
    let mut spans: Vec<(usize, usize, &str)> = found
        .iter()
        .map(|m| (m.start, m.end, m.pattern.as_str()))
        .collect();
    spans.sort_unstable();
    assert_eq!(
        spans,
        vec![(0, 4, "abcd"), (2, 4, "cd")],
        "\"cd\" must be reported at [2,4), not at the whole walker's [0,4)"
    );
    for m in &found {
        assert_eq!(
            m.text,
            &"abcd"[m.start..m.end],
            "matched text must be the pattern's own span"
        );
    }
}

/// The skip in the exact scan matches folded bytes against a trie of folded patterns, so a
/// case-insensitive engine must not skip past an uppercase occurrence.
#[test]
fn exact_search_skip_respects_case_folding() {
    let fac = FuzzyAhoCorasickBuilder::new()
        .case_insensitive(true)
        .build(["hello", "world"]);
    // Uppercase first letters, and text with no lowercase occurrence of either at all.
    let text = "HELLO WORLD";
    let found = fac.search(text, &SearchOptions::new()).unwrap();
    let mut spans: Vec<(usize, usize, &str)> = found
        .iter()
        .map(|m| (m.start, m.end, m.pattern.as_str()))
        .collect();
    spans.sort_unstable();
    assert_eq!(spans, vec![(0, 5, "hello"), (6, 11, "world")]);

    // A haystack whose only occurrence is uppercase, buried in filler that shares no grapheme
    // with any pattern's first letter — so the skip has to cross the filler to reach it.
    let text = "xyz HELLO xYz";
    let found = fac.search(text, &SearchOptions::new()).unwrap();
    let mut spans: Vec<(usize, usize, &str)> = found
        .iter()
        .map(|m| (m.start, m.end, m.pattern.as_str()))
        .collect();
    spans.sort_unstable();
    assert_eq!(spans, vec![(4, 9, "hello")]);
}

/// The exact scan must keep reporting every overlapping occurrence, not just the leftmost.
#[test]
fn exact_search_reports_all_overlapping_occurrences() {
    let fac = FuzzyAhoCorasickBuilder::new().build(["aa"]);
    let found = fac.search("aaaa", &SearchOptions::new()).unwrap();
    let mut spans: Vec<(usize, usize)> = found.iter().map(|m| (m.start, m.end)).collect();
    spans.sort_unstable();
    assert_eq!(spans, vec![(0, 2), (1, 3), (2, 4)]);
}

/// Lock in the invariant the single-pass scan restores: a match that consumed no edits must have a
/// span exactly as long as its pattern.
///
/// The BFS this replaced restarted at every start position and read the *fail-propagated* output of
/// whatever node it reached, so a pattern that is merely a suffix of the consumed text came back a
/// second time at the walker's whole span -- e.g. `"bcd"` as `[0,4)` / `"abcd"`, `"cat"` as `[0,6)`
/// / `"concat"`, `"aa"` as `[1,4)` / `"aaa"`. Such a match is self-contradictory: it claims
/// `edits == 0` while its span is longer than the pattern it matched. (With insertions a span
/// legitimately *is* longer, which is why the check is conditioned on `edits == 0`.)
#[test]
fn exact_matches_of_zero_edits_span_exactly_their_pattern() {
    let cases: &[(&[&str], &str)] = &[
        (&["abcd", "cd"], "abcd"),
        (&["abc", "abcd", "bc", "bcd"], "abcd"),
        (&["cat", "cats", "concat"], "concats"),
        (&["aa", "aaa"], "aaaa"),
        (&["привет", "ивет"], "привет"),
        (&["日本", "本日"], "日本"),
    ];
    for (patterns, text) in cases {
        let fac = FuzzyAhoCorasickBuilder::new().build(patterns.to_vec());
        let found = fac.search(text, &SearchOptions::new()).unwrap();
        assert!(
            !found.is_empty(),
            "expected matches for {patterns:?} in {text:?}"
        );
        for m in &found {
            let span_len = m.text.chars().count();
            assert_eq!(
                m.edits,
                0,
                "probe expects exact-only matches, got pattern={:?} text={:?} edits={}",
                m.pattern.as_str(),
                m.text,
                m.edits
            );
            assert_eq!(
                span_len,
                m.pattern.grapheme_len,
                "zero-edit match of {:?} spans {span_len} graphemes ({:?})",
                m.pattern.as_str(),
                m.text
            );
        }
    }
}

/// The single-pass scan is a different code path from the BFS, so it needs its own agreement check:
/// for patterns where the BFS cannot over-report (no pattern is a suffix of another pattern's
/// trie path), the two must produce identical match sets.
#[test]
fn exact_scan_agrees_with_bfs_on_non_suffix_patterns() {
    let fac = FuzzyAhoCorasickBuilder::new().build(["abc", "bcd", "cde", "xyz"]);
    let text = "abc bcd cde xyz abcxyz";
    for (threshold, options) in [
        (0.5, SearchOptions::new()),
        (0.9, SearchOptions::new().sorted().non_overlapping()),
        (1.0, SearchOptions::new().sorted().non_overlapping()),
    ] {
        let exact = fac.search(text, &options.threshold(threshold)).unwrap();
        // Same patterns on the BFS: a one-edit budget, evaluated at a threshold only an exact
        // match can clear, which restricts it to the same set of matches.
        let bfs_engine = FuzzyAhoCorasickBuilder::new()
            .fuzzy(FuzzyLimits::new().edits(1))
            .build(["abc", "bcd", "cde", "xyz"]);
        let via_bfs = bfs_engine.search(text, &options.threshold(1.0)).unwrap();
        let mut a: Vec<(usize, usize, usize, u32)> = exact
            .iter()
            .map(|m| (m.start, m.end, m.pattern_index, m.similarity.to_bits()))
            .collect();
        let mut b: Vec<(usize, usize, usize, u32)> = via_bfs
            .iter()
            .map(|m| (m.start, m.end, m.pattern_index, m.similarity.to_bits()))
            .collect();
        a.sort_unstable();
        b.sort_unstable();
        assert_eq!(a, b, "exact scan and BFS disagree at threshold {threshold}");
    }
}

/// The builder no longer bakes inherited patterns into `output`; the fuzzy search reports only a
/// node's own patterns, and a suffix pattern is found from its own start position. So the invariant
/// has to hold for *fuzzy* searches too, where the BFS is still the engine.
#[test]
fn fuzzy_matches_of_zero_edits_span_exactly_their_pattern() {
    let cases: &[(&[&str], u8, &str)] = &[
        (&["abcd", "cd"], 1, "abcd"),
        (&["abc", "bc"], 1, "abc"),
        (&["aa", "aaa"], 1, "aaaa"),
        (&["привет", "ивет"], 1, "привет"),
        (&["NA", "MENA"], 1, "xMENAy"),
    ];
    for (patterns, edits, text) in cases {
        let fac = FuzzyAhoCorasickBuilder::new()
            .fuzzy(FuzzyLimits::new().edits(*edits))
            .build(patterns.to_vec());
        let found = fac.search(text, &SearchOptions::new()).unwrap();
        assert!(!found.is_empty(), "expected matches for {patterns:?}");
        for m in &found {
            if m.edits != 0 {
                continue;
            }
            assert_eq!(
                m.text.chars().count(),
                m.pattern.grapheme_len,
                "zero-edit match of {:?} spans {} graphemes ({:?})",
                m.pattern.as_str(),
                m.text.chars().count(),
                m.text
            );
        }
    }
}

/// Nested / suffix-related pattern sets stress the exact scan's output links: every pattern that
/// ends at a position must be reported, whether it ends at the reached node or at a failure
/// ancestor. Checked against a brute-force scan for completeness in both directions, so a broken
/// link shows up as a missing *or* an extra match.
#[test]
fn exact_scan_finds_every_pattern_ending_at_each_position() {
    let text = "abcabc";
    for patterns in [
        vec!["a", "aa", "aaa"],
        vec!["ab", "b", "bc", "c"],
        vec!["abc", "bc", "c", "b"],
    ] {
        let fac = FuzzyAhoCorasickBuilder::new().build(patterns.clone());
        let found: std::collections::BTreeSet<(String, usize, usize)> = fac
            .search(text, &SearchOptions::new())
            .unwrap()
            .iter()
            .map(|m| (m.pattern.as_str().to_string(), m.start, m.end))
            .collect();

        let mut expected = std::collections::BTreeSet::new();
        for p in &patterns {
            let n = p.len();
            for start in 0..=(text.len() - n) {
                if &text[start..start + n] == *p {
                    expected.insert(((*p).to_string(), start, start + n));
                }
            }
        }
        assert_eq!(found, expected, "pattern set {patterns:?} on {text:?}");
    }
}

/// A pattern that is a suffix of another pattern's trie path must be scored on *its own* alignment.
///
/// This was listed as a known issue: a walk that matches `"abcd"` also passes through the node where
/// `"cd"` ends, so when a node's output list merged inherited patterns the short pattern inherited
/// the long walk's penalties and was understated. Since `output` now holds only the patterns ending
/// at their own node, a reported match's node *is* the pattern's end node and the walk is that
/// pattern's alignment.
#[test]
fn suffix_pattern_is_scored_on_its_own_alignment() {
    let subst = FuzzyPenalties::default().substitution;
    // 'X' is 0x58, outside the `b'a'..=b'z'` range the default similarity table draws its consonant
    // pairs from, so it scores 0 against 'c' and the substitution costs the full amount.
    let subst_x_for_c = subst;

    let fac = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(2))
        .build(["abcd", "cd"]);

    let mut m = fac
        .search("abXd", &SearchOptions::new().threshold(0.0))
        .unwrap();
    m.sort_by_key(|x| (x.start, x.end, x.pattern_index));

    // "cd" against "Xd" at offset 2: one substitution, so (2 - cost) / 2.
    let cd_own = (2.0 - subst_x_for_c) / 2.0;
    let scored = m
        .iter()
        .find(|x| x.pattern.as_str() == "cd" && x.start == 2 && x.end == 4)
        .expect("\"cd\" should match \"Xd\" at [2,4)");
    assert!(
        (scored.similarity - cd_own).abs() < 1e-6,
        "\"cd\" at [2,4) scored {} but its own alignment gives {cd_own}",
        scored.similarity
    );

    // Nothing anywhere may carry the long walk's score. A two-substitution walk that reaches
    // "abcd"'s node would score "cd" at (2 - 2 * 1.43) / 2, i.e. negative, and a threshold below
    // zero would be needed to keep it -- so compare the scores directly rather than relying on that.
    let long_walk = (2.0 - 2.0 * subst) / 2.0;
    for x in m.iter().filter(|x| x.pattern.as_str() == "cd") {
        assert!(
            (x.similarity - long_walk).abs() > 1e-6,
            "\"cd\" at [{},{}) is scored {} -- the two-substitution long walk's score",
            x.start,
            x.end,
            x.similarity
        );
    }
}

/// Streaming must return exactly the whole-input matches, once each, for multi-grapheme text.
///
/// The existing streaming test uses one pattern and ASCII filler that cannot fuzzy-match it, so
/// per-window and whole-input selection agree by construction. This exercises the parts that make
/// windowing non-trivial and that the above sidesteps:
///
/// * the window is a *byte* target but the retained overlap is counted in *graphemes*, so with
///   multi-byte clusters a 256 KiB window holds far fewer than 256 KiB graphemes and the commit
///   boundary is pushed back by byte amount, not grapheme count;
/// * several patterns of different lengths, so the overlap is set by the longest and the shorter
///   ones must not be split either;
/// * a needle straddling a window boundary, which is the whole reason the overlap exists.
///
/// Both orderings that are supposed to agree with a whole-input search are checked, and each match
/// must appear exactly once -- a duplicated or dropped boundary match is the characteristic failure
/// here, and it is invisible unless the input is larger than one window.
#[test]
fn streaming_matches_whole_input_on_multibyte_text() {
    let engine = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(1))
        .case_insensitive(true)
        .build(["naïve", "café", "straße"]);

    // Multi-byte clusters throughout, so bytes and graphemes differ by a wide margin, with the
    // needles separated by filler that cannot fuzzy-match any of them.
    let filler = "the quick bröwn föx jumps ovér the lazy dög. ".repeat(40);
    let mut input = String::new();
    let mut expected = 0usize;
    while input.len() < 700_000 {
        input.push_str(&filler);
        input.push_str("Naïve Café ");
        input.push_str(&filler);
        input.push_str("STRASSE ");
        expected += 2;
    }

    // Streaming selects non-overlapping matches per window and offers no option to ask for
    // anything else -- a match set is handed to the caller in pieces, and overlap resolution is
    // what makes the pieces disjoint. So the yardstick is the whole-input search under those same
    // options, not the default `Unsorted + Keep` primitive.
    let opts = SearchOptions::new()
        .threshold(0.8)
        .sorted()
        .non_overlapping();
    {
        let mut whole: Vec<(u64, u64, usize)> = engine
            .search(&input, &opts)
            .unwrap()
            .iter()
            .map(|m| (m.start as u64, m.end as u64, m.pattern_index))
            .collect();
        whole.sort_unstable();
        assert!(
            whole.len() >= expected,
            "the fixture should contain at least {expected} matches, found {}",
            whole.len()
        );

        // The iterator form: each match exactly once, at absolute offsets.
        let mut streamed: Vec<(u64, u64, usize)> = engine
            .stream_matches(input.as_bytes(), 0.8)
            .map(|m| {
                let m = m.expect("reading from a slice cannot fail");
                (m.start, m.end, m.pattern_index)
            })
            .collect();
        streamed.sort_unstable();

        // Every match exactly once: a duplicate or a gap means the boundary logic dropped or
        // re-emitted one.
        let mut dedup = streamed.clone();
        dedup.dedup();
        assert_eq!(
            dedup.len(),
            streamed.len(),
            "streaming reported duplicate matches: {streamed:?}"
        );
        assert_eq!(
            streamed,
            whole,
            "streaming disagrees with a whole-input search ({} vs {} matches)",
            streamed.len(),
            whole.len()
        );
    }
}

/// The parallel streaming forms must agree with their serial counterparts across many windows.
///
/// The existing parallel test says so in a comment: "Even with 1 window and 8 threads, output order
/// and bytes must be exact." With a single window there is no producer handing work to workers and
/// no ordered reassembly — the whole concurrent part of these APIs is bypassed. Everything
/// interesting about them lives in exactly that machinery, and it was only ever exercised with one
/// window.
///
/// So: an input several windows long, a range of thread counts (including one, which must reduce to
/// the serial path, and more threads than windows, which must not deadlock or drop work), and
/// needles placed to straddle boundaries. The docs claim `replace_stream_parallel` is byte-identical
/// to `replace_stream`, and that output is *ordered*, so that is asserted exactly. Matches from the
/// parallel search are compared as a set, since their arrival order is documented as arbitrary.
#[test]
fn parallel_streaming_agrees_with_serial_across_many_windows() {
    let engine = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(1))
        .case_insensitive(true)
        .build(["needle", "thistle"]);

    let filler = "the quick brown fox jumps over the lazy dog. ".repeat(40);
    let mut input = String::new();
    let mut needles = 0usize;
    let mut thistles = 0usize;
    while input.len() < 900_000 {
        input.push_str(&filler);
        input.push_str("needle ");
        needles += 1;
        // A second pattern immediately after the first, so the two land adjacent and some of them
        // straddle a window boundary depending on where the 256 KiB cut falls.
        input.push_str("thistle");
        thistles += 1;
    }
    let total = needles + thistles;
    let bytes = input.as_bytes();

    // 900 KiB over a 256 KiB window is three or four windows, so the ranges below cover
    // "one thread, still many windows" through "far more threads than windows".
    for threads in [1usize, 2, 3, 8, 64] {
        // --- replace: byte-identical, and in order ---
        let mut serial = Vec::new();
        engine
            .replace_stream(bytes, &mut serial, 0.8, |m| {
                Some(if m.pattern_index == 0 { "N" } else { "T" })
            })
            .unwrap();
        let mut parallel = Vec::new();
        engine
            .replace_stream_parallel(bytes, &mut parallel, threads, 0.8, |m| {
                Some(if m.pattern_index == 0 { "N" } else { "T" })
            })
            .unwrap();
        assert_eq!(
            String::from_utf8(serial.clone()).unwrap(),
            String::from_utf8(parallel.clone()).unwrap(),
            "replace_stream_parallel diverged from replace_stream with {threads} threads"
        );
        // The output must actually contain work, or the comparison is vacuous.
        assert_eq!(
            String::from_utf8(serial.clone())
                .unwrap()
                .matches('N')
                .count(),
            needles,
            "the serial replace should have substituted every needle, at {threads} threads"
        );

        // --- search: same matches, order not guaranteed ---
        let mut serial_hits: Vec<(u64, u64, usize)> = Vec::new();
        engine
            .search_stream(bytes, 0.8, |m| {
                serial_hits.push((m.start, m.end, m.pattern_index));
            })
            .expect("reading from a slice cannot fail");
        let mut parallel_hits: Vec<(u64, u64, usize)> = Vec::new();
        engine
            .search_stream_parallel(bytes, 0.8, threads, |m| {
                parallel_hits.push((m.start, m.end, m.pattern_index));
            })
            .expect("reading from a slice cannot fail");
        assert_eq!(
            serial_hits.len(),
            total,
            "the serial search should have found every needle, at {threads} threads"
        );
        assert_eq!(
            parallel_hits.len(),
            total,
            "the parallel search found {} of {total} needles with {threads} threads",
            parallel_hits.len()
        );
        // No window emitted twice: matches are owned by exactly one window, so duplicates would
        // mean a window was reprocessed or its overlap region double-counted.
        let mut dedup = parallel_hits.clone();
        dedup.sort_unstable();
        dedup.dedup();
        assert_eq!(
            dedup.len(),
            parallel_hits.len(),
            "the parallel search emitted duplicate matches at {threads} threads"
        );
        serial_hits.sort_unstable();
        parallel_hits.sort_unstable();
        assert_eq!(
            serial_hits, parallel_hits,
            "the parallel search found a different match set at {threads} threads"
        );
    }
}

/// Ranking must use grapheme count, not byte count.
///
/// Scoring is explicitly measured in grapheme clusters -- `Pattern::grapheme_len` is what divides the
/// penalty -- and the docs say the same: "Pattern length N, which drives scoring, is measured in
/// grapheme clusters." The ranking comparators used `Pattern::len()`, which is documented as
/// *bytes*. For ASCII the two agree and nobody notices; for anything else the ranking depends on how
/// the pattern happens to be encoded rather than on what it contains.
///
/// It is worst in `Order::CoverageWeighted`, whose score is `similarity² × pattern.len()`. Similarity
/// is a per-grapheme fraction, so multiplying it by a byte count mixes units: a 4-grapheme Cyrillic
/// pattern scores as if it were twice as long as a 4-grapheme Latin one and wins every comparison
/// against it at equal similarity. That is not a tiebreaker, it decides which match is selected.
#[test]
fn ranking_uses_grapheme_length_not_byte_length() {
    // Same grapheme count (4), same similarity (1.0), different byte length.
    let latin = "abcd"; // 4 graphemes, 4 bytes
    let cyrillic = "\u{430}\u{431}\u{432}\u{433}"; // а б в г — 4 graphemes, 8 bytes
    assert_eq!(
        latin.graphemes(true).count(),
        cyrillic.graphemes(true).count()
    );
    assert!(
        cyrillic.len() > latin.len(),
        "the fixture must differ in bytes"
    );

    // A haystack where both appear adjacent, so they compete for the same span under
    // non-overlapping resolution and the ranking decides the winner.
    let text = format!("{latin} {cyrillic}");
    let engine = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(0))
        .build([latin, cyrillic]);

    let hits = engine
        .search(
            &text,
            &SearchOptions::new()
                .threshold(0.8)
                .sorted()
                .non_overlapping(),
        )
        .unwrap();
    assert!(
        !hits.is_empty(),
        "the fixture should produce matches, got {hits:?}"
    );

    // Under any order, the first match must be the one whose *pattern* is longer in graphemes --
    // and since they are equal in graphemes, that is decided by the documented tiebreakers
    // (longer matched text, then earlier span) rather than by encoding.
    let first = &hits[0];
    let expected_first_len = 4;
    assert_eq!(
        first.pattern.grapheme_len,
        expected_first_len,
        "unexpected fixture shape: first match is {:?} at [{},{})",
        first.pattern.as_str(),
        first.start,
        first.end
    );

    // The decisive check. Note `Overlap::Keep` rather than `NonOverlapping`: overlap resolution
    // re-sorts the kept matches by `start`, which throws the ranking away, so the order can only be
    // observed where the order survives.
    let coverage = engine
        .search(
            &text,
            &SearchOptions::new().threshold(0.8).coverage_weighted(),
        )
        .unwrap();
    let winner = &coverage[0];
    assert_eq!(
        coverage.len(),
        2,
        "the fixture should produce one match per pattern, got {coverage:?}"
    );
    let by_bytes_longer = winner.pattern.as_str() == cyrillic;
    assert!(
        !by_bytes_longer,
        "coverage weighting ranked {:?} above {:?} purely because it is longer in bytes \
         (similarities {:?}); pattern length must be counted in graphemes",
        winner.pattern.as_str(),
        latin,
        coverage.iter().map(|m| m.similarity).collect::<Vec<_>>()
    );
}

/// The finished automaton keeps `transitions` entries only for the graphemes a `char` does not
/// tell apart, of several `char`s: an ASCII trie, and one of single-`char` graphemes outside ASCII,
/// carry no map at all, while every edge is still found by both exact and fuzzy search.
#[test]
fn finished_trie_keeps_only_transitions_a_char_cannot_tell() {
    let ascii = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(1))
        .build(["ivanov", "petrov", "sidorov"]);
    assert!(ascii.nodes.iter().all(|n| n.transitions.is_empty()));

    let single = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(1))
        .build(["naïve", "日本語", "иванов"]);
    assert!(single.nodes.iter().all(|n| n.transitions.is_empty()));

    // `e` and a combining acute: one grapheme of two `char`s.
    let mixed = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(1))
        .build(["naïve", "日本語", "plain", "e\u{301}cole"]);
    let kept: usize = mixed.nodes.iter().map(|n| n.transitions.len()).sum();
    assert_eq!(kept, 1);
    assert!(
        mixed
            .nodes
            .iter()
            .flat_map(|n| n.transitions.iter().map(|(grapheme, _)| grapheme))
            .all(|g| g.chars().count() > 1)
    );
    let opts = SearchOptions::new().threshold(0.6);
    for (engine, text, pattern) in [
        (&mixed, "a naïve b", "naïve"),
        (&mixed, "x 日本語 y", "日本語"),
        (&mixed, "naive", "naïve"),
        (&mixed, "l'e\u{301}cole", "e\u{301}cole"),
        (&mixed, "l'e\u{301}colle", "e\u{301}cole"),
        (&single, "x 日本語 y", "日本語"),
        (&single, "иваноф", "иванов"),
    ] {
        let found = engine.search(text, &opts).unwrap();
        assert!(
            found.iter().any(|m| m.pattern.as_str() == pattern),
            "{pattern} not found in {text:?}: {found:?}"
        );
    }
}

/// A profile must behave exactly like an automaton built with that profile's per-pattern limits:
/// one trie serving several limit settings is only sound if no search can tell the difference.
/// Random pattern sets, haystacks and per-pattern limits (total `edits`, per-type caps, and patterns
/// left exact), compared match for match against a separately built automaton — through the plain
/// search and through the pre-filter, at several thresholds.
#[test]
fn profile_matches_dedicated_automaton() {
    use crate::{FuzzyMatch, FuzzyMatches, NumEdits, ProfileId, SearchError};

    const ALPHA: &[u8] = b"abcdeoiu";

    // Limits as a function of the pattern, so the same rule can feed both a profile and the
    // dedicated automaton's `Pattern::fuzzy`. `salt` varies the rule between profiles.
    fn rule(salt: usize, p: &Pattern) -> Option<FuzzyLimits> {
        let h = p
            .pattern
            .bytes()
            .fold(salt, |h, b| h.wrapping_mul(31).wrapping_add(b as usize));
        match (h + p.grapheme_len) % 5 {
            0 => None,
            1 => Some(FuzzyLimits::new().edits(1)),
            2 => Some(FuzzyLimits::new().edits(2)),
            3 => Some(FuzzyLimits::new().insertions(1).substitutions(1)),
            _ => Some(FuzzyLimits::new().deletions(1).swaps(1).insertions(2)),
        }
    }
    fn key(m: &FuzzyMatch) -> (usize, usize, usize, u32, [NumEdits; 5]) {
        (
            m.start,
            m.end,
            m.pattern_index,
            m.similarity.to_bits(),
            [m.insertions, m.deletions, m.substitutions, m.swaps, m.edits],
        )
    }
    fn keys(matches: &FuzzyMatches) -> Vec<(usize, usize, usize, u32, [NumEdits; 5])> {
        let mut v: Vec<_> = matches.iter().map(key).collect();
        v.sort_unstable();
        v
    }

    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = move |bound: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % bound as u64) as usize
    };
    let mut compared = 0usize;
    for round in 0..60 {
        let count = 1 + next(12);
        let patterns: Vec<String> = (0..count)
            .map(|_| {
                (0..=next(7))
                    .map(|_| ALPHA[next(ALPHA.len())] as char)
                    .collect()
            })
            .collect();
        // Default profile: builder-wide limits on some rounds, so the default keeps its own
        // semantics alongside the extra profiles.
        let mut builder = FuzzyAhoCorasickBuilder::new().case_insensitive(round % 2 == 0);
        if round % 3 == 0 {
            builder = builder.fuzzy(FuzzyLimits::new().edits(1));
        }
        let salts = [1usize, 2, 3];
        let ids: Vec<ProfileId> = salts
            .iter()
            .map(|&salt| builder.profile(move |p| rule(salt, p)))
            .collect();
        let shared = builder.build(patterns.iter().map(String::as_str));
        assert_eq!(shared.profile_count(), 1 + salts.len());
        let shared_pf = shared.with_prefilter();

        for (&salt, &id) in salts.iter().zip(&ids) {
            let dedicated = FuzzyAhoCorasickBuilder::new()
                .case_insensitive(round % 2 == 0)
                .build(patterns.iter().map(|p| {
                    let pattern = Pattern::from(p.as_str());
                    match rule(salt, &pattern) {
                        Some(limits) => pattern.fuzzy(limits),
                        None => pattern,
                    }
                }));
            let dedicated_pf = dedicated.with_prefilter();
            for _ in 0..8 {
                let text: String = (0..next(24))
                    .map(|_| match next(10) {
                        0 => ' ',
                        _ => ALPHA[next(ALPHA.len())] as char,
                    })
                    .collect();
                for threshold in [0.0, 0.5, 0.8] {
                    let want = dedicated
                        .search(&text, &SearchOptions::new().threshold(threshold))
                        .unwrap();
                    let opts = SearchOptions::new().threshold(threshold).profile(id);
                    let got = shared.search(&text, &opts).unwrap();
                    assert_eq!(
                        keys(&got),
                        keys(&want),
                        "profile {salt} diverged: patterns {patterns:?}, text {text:?}, threshold {threshold}"
                    );
                    let got_pf = shared_pf.search(&text, &opts).unwrap();
                    let want_pf = dedicated_pf
                        .search(&text, &SearchOptions::new().threshold(threshold))
                        .unwrap();
                    assert_eq!(
                        keys(&got_pf),
                        keys(&want_pf),
                        "prefiltered profile {salt} diverged"
                    );
                    compared += 1;
                }
            }
        }

        // The default profile is untouched by the extra ones.
        let mut plain = FuzzyAhoCorasickBuilder::new().case_insensitive(round % 2 == 0);
        if round % 3 == 0 {
            plain = plain.fuzzy(FuzzyLimits::new().edits(1));
        }
        let plain = plain.build(patterns.iter().map(String::as_str));
        for text in ["abc", "oiu aeb", "dddd"] {
            let opts = SearchOptions::new().threshold(0.5);
            assert_eq!(
                keys(&shared.search(text, &opts).unwrap()),
                keys(&plain.search(text, &opts).unwrap())
            );
        }

        // An id the automaton doesn't have is an error, not a panic or a silent default.
        let bogus = SearchOptions::new().profile(ProfileId(99));
        assert!(matches!(
            shared.search("abc", &bogus),
            Err(SearchError::UnknownProfile { profiles: 4, .. })
        ));
        assert!(matches!(
            shared_pf.search("abc", &bogus),
            Err(SearchError::UnknownProfile { .. })
        ));
    }
    assert!(compared > 1000);
}

/// `Node` is the unit the search streams through; its size is part of the memory/speed budget.
/// (A debug build's nodes carry extra fields.)
#[test]
#[cfg(not(debug_assertions))]
fn node_is_one_cache_line() {
    assert_eq!(std::mem::size_of::<crate::structs::Node>(), 64);
    assert_eq!(std::mem::align_of::<crate::structs::Node>(), 64);
}

/// Every node's edges and patterns are a stretch of the automaton's arrays, the edges those to
/// its children in order and the patterns those that end at it -- what [`Span::of`] reads
/// unchecked (see [`Span`](crate::structs::Span)).
#[test]
fn every_node_spans_its_own_edges_and_patterns() {
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state as usize
    };
    for round in 0..200 {
        let count = [0usize, 1, 2, 7, 40, 300][round % 6];
        let patterns: Vec<String> = (0..count)
            .map(|_| {
                (0..next() % 7)
                    .map(|_| ['a', 'b', 'c', 'я', 'é', '日'][next() % 6])
                    .collect()
            })
            .collect();
        let engine = FuzzyAhoCorasickBuilder::new()
            .fuzzy(FuzzyLimits::new().edits(1))
            .build(patterns.iter().map(String::as_str));
        assert_eq!(engine.edges.len(), engine.nodes.len() - 1);
        assert_eq!(engine.outputs.len(), patterns.len());
        let (mut edges_seen, mut outputs_seen) = (0, 0);
        for (i, node) in engine.nodes.iter().enumerate() {
            let edges = node.edges.of(&engine.edges);
            for edge in edges {
                // Each node but the root has one edge into it, and they come in node order.
                edges_seen += 1;
                assert_eq!(edge.next() as usize, edges_seen, "round {round}, node {i}");
            }
            for &pattern in node.output.of(&engine.outputs) {
                outputs_seen += 1;
                // The pattern's own graphemes lead from the root to this node.
                let mut at = 0u32;
                for g in unicode_segmentation::UnicodeSegmentation::graphemes(
                    patterns[pattern as usize].as_str(),
                    true,
                ) {
                    at = engine.nodes[at as usize]
                        .find_transition(&engine.edges, g)
                        .expect("a pattern's path is in the trie");
                }
                assert_eq!(at as usize, i, "round {round}, pattern {pattern}");
            }
        }
        assert_eq!(edges_seen, engine.edges.len());
        assert_eq!(outputs_seen, patterns.len());
    }
}

/// A pattern grapheme of several `char`s (`a` + a combining accent) is not the plain `a` it begins
/// with: it must neither be taken for the exact transition on `a` nor change what the automaton's
/// other patterns match.
#[test]
fn multi_char_grapheme_edge_is_not_its_first_char() {
    let limits = |len: usize| FuzzyLimits::new().edits(len.div_ceil(3).max(3) as u8);
    let search = |patterns: &[&str], haystack: &str| {
        let engine = FuzzyAhoCorasickBuilder::new().case_insensitive(true).build(
            patterns
                .iter()
                .map(|p| Pattern::from(*p).fuzzy(limits(p.chars().count()))),
        );
        let found = engine
            .search(haystack, &SearchOptions::new().threshold(0.65))
            .unwrap();
        let mut found: Vec<_> = found
            .iter()
            .map(|m| {
                (
                    m.pattern.pattern.clone(),
                    m.start,
                    m.end,
                    m.similarity.to_bits(),
                    [m.insertions, m.deletions, m.substitutions, m.swaps],
                )
            })
            .collect();
        found.sort();
        found
    };
    let alone = search(&["NIKOLAOU"], "BRKIU Nikola");
    assert_ne!(alone, []);
    for accented_first in [true, false] {
        let patterns: &[&str] = if accented_first {
            &["NIKOLA\u{301}I", "NIKOLAOU"]
        } else {
            &["NIKOLAOU", "NIKOLA\u{301}I"]
        };
        let mut with_neighbour = search(patterns, "BRKIU Nikola");
        with_neighbour.retain(|m| m.0 == "NIKOLAOU");
        assert_eq!(
            with_neighbour, alone,
            "accented pattern first: {accented_first}"
        );
    }
    // The same on the text side: a decomposed accented letter is not an exact match of the plain
    // one, whichever way round.
    for (pattern, haystack) in [("ex", "e\u{301}x"), ("e\u{301}x", "ex")] {
        let found = search(&[pattern], haystack);
        assert!(
            found.iter().all(|m| m.4 != [0, 0, 0, 0]),
            "{pattern:?} in {haystack:?}: {found:?}"
        );
    }
}

/// The completion bound prunes a state whose patterns need letters the rest of the text lacks —
/// not one that can still pay for them: a letter deleted at the very end of the text, where no
/// letter is left at all, and the letters of a pattern among many that the text has none of.
#[test]
fn a_letter_the_rest_of_the_text_lacks_is_still_deleted_or_substituted() {
    let limits = FuzzyLimits::new()
        .insertions(1)
        .deletions(1)
        .substitutions(1)
        .swaps(1);
    let engine = FuzzyAhoCorasickBuilder::new()
        .fuzzy(limits)
        .build(["ya", "cc"]);
    let found = engine
        .search("cyaay", &SearchOptions::new().threshold(0.4))
        .unwrap();
    assert!(
        found
            .iter()
            .any(|m| m.pattern.pattern == "ya" && (m.start, m.end) == (4, 5) && m.deletions == 1),
        "the `y` at the end of the text is `ya` less its last letter"
    );

    // Each name among the others is matched as it is alone, where the bound has least to go on.
    let names = [
        "smirnov",
        "smirnova",
        "smith",
        "schmidt",
        "johnson",
        "ivanov",
        "petrov",
        "sidorov",
        "kuznetsov",
        "popov",
        "sokolov",
        "lebedev",
        "kozlov",
        "novikov",
        "morozov",
        "john",
    ];
    let loose = FuzzyLimits::new().edits(3);
    let all = FuzzyAhoCorasickBuilder::new()
        .fuzzy(loose.clone())
        .build(names);
    for text in [
        "john smith",
        "jon smyth",
        "ivan petrovich sidorow",
        "smirnof",
        "x",
    ] {
        let opts = SearchOptions::new().threshold(0.6);
        let together = all.search(text, &opts).unwrap();
        for name in names {
            let alone = FuzzyAhoCorasickBuilder::new()
                .fuzzy(loose.clone())
                .build([name]);
            let key = |m: &crate::FuzzyMatch| (m.start, m.end, m.edits, m.similarity.to_bits());
            let mut own: Vec<_> = alone.search(text, &opts).unwrap().iter().map(key).collect();
            let mut among: Vec<_> = together
                .iter()
                .filter(|m| m.pattern.pattern == name)
                .map(key)
                .collect();
            own.sort_unstable();
            among.sort_unstable();
            assert_eq!(among, own, "{name} in {text:?}");
        }
    }
}

/// A cap on one kind of edit holds under a total budget that is larger: the total does not
/// lift it.
#[test]
fn a_cap_on_a_kind_of_edit_holds_under_a_total() {
    let whole = |limits: &FuzzyLimits, text: &str| {
        let engine = FuzzyAhoCorasickBuilder::new()
            .fuzzy(limits.clone())
            .build(["abcdefgh"]);
        let per_pattern =
            FuzzyAhoCorasickBuilder::new().build([Pattern::from("abcdefgh").fuzzy(limits.clone())]);
        let opts = SearchOptions::new().threshold(0.5);
        let found = |engine: &FuzzyAhoCorasick| {
            engine
                .search(text, &opts)
                .unwrap()
                .iter()
                .any(|m| m.start == 0 && m.end == text.len())
        };
        let (is, is_per_pattern) = (found(&engine), found(&per_pattern));
        assert_eq!(is, is_per_pattern, "{limits:?} {text:?}");
        is
    };
    let one_substitution = FuzzyLimits::new().edits(2).substitutions(1);
    // One substitution, and with it a deletion or an insertion: within both.
    assert!(whole(&one_substitution, "abxdefgh"));
    assert!(whole(&one_substitution, "abxdefh"));
    assert!(whole(&one_substitution, "abxdefgzh"));
    // Two are within the total and over the cap (and no two other edits make them).
    assert!(!whole(&one_substitution, "abxdefyh"));
    assert!(whole(&FuzzyLimits::new().edits(2), "abxdefyh"));
    // Likewise a swap that the cap leaves none of.
    assert!(whole(&FuzzyLimits::new().edits(1), "bacdefgh"));
    assert!(!whole(&FuzzyLimits::new().edits(1).swaps(0), "bacdefgh"));
}

/// Two graphemes swapped are matched from the node before them to the one after, over a node
/// that no state may get to: here the `c` after `ab`, which the text has a `d` in the place of,
/// under limits that allow a swap and nothing else. What tells the nodes a state can be at
/// (`reachable` in `search.rs`) has to go on below it all the same.
#[test]
fn a_swap_goes_over_a_node_no_state_gets_to() {
    use crate::search::BOUND_FILLS;
    let engine = FuzzyAhoCorasickBuilder::new()
        .build([Pattern::from("abcdefgh").fuzzy(FuzzyLimits::new().swaps(1))]);
    BOUND_FILLS.with(|fills| fills.set(0));
    let text = "abdcefgh";
    let found = engine
        .search(text, &SearchOptions::new().threshold(0.5))
        .unwrap();
    assert!(
        BOUND_FILLS.with(std::cell::Cell::get) > 0,
        "the bound was not filled, so this test proved nothing"
    );
    assert!(
        found
            .iter()
            .any(|m| m.start == 0 && m.end == text.len() && m.swaps == 1),
        "{found:?}"
    );
}

/// A match by one edit of each kind, under limits that allow that kind alone: every node on the
/// pattern's path is one a state gets to and completes the pattern from by that edit, wherever in
/// the pattern it falls, and none is left out of the bound's table (`reachable` in `search.rs`).
#[test]
fn one_edit_of_each_kind_keeps_the_nodes_on_its_path() {
    use crate::search::BOUND_FILLS;
    let pattern = "abcdefgh";
    let kinds: [(&str, FuzzyLimits, Vec<String>); 4] = [
        (
            "insertion",
            FuzzyLimits::new().insertions(1),
            (1..pattern.len())
                .map(|at| format!("{}x{}", &pattern[..at], &pattern[at..]))
                .collect(),
        ),
        (
            "deletion",
            FuzzyLimits::new().deletions(1),
            (0..pattern.len())
                .map(|at| format!("{}{}", &pattern[..at], &pattern[at + 1..]))
                .collect(),
        ),
        (
            "substitution",
            FuzzyLimits::new().substitutions(1),
            (0..pattern.len())
                .map(|at| format!("{}x{}", &pattern[..at], &pattern[at + 1..]))
                .collect(),
        ),
        (
            "swap",
            FuzzyLimits::new().swaps(1),
            (0..pattern.len() - 1)
                .map(|at| {
                    let mut swapped = pattern.as_bytes().to_vec();
                    swapped.swap(at, at + 1);
                    String::from_utf8(swapped).unwrap()
                })
                .collect(),
        ),
    ];
    for (kind, limits, texts) in kinds {
        let engine = FuzzyAhoCorasickBuilder::new().build([Pattern::from(pattern).fuzzy(limits)]);
        for text in texts {
            // Among other words, so that the match is neither at the text's start nor its end.
            let text = format!("zz {text} zz");
            BOUND_FILLS.with(|fills| fills.set(0));
            let found = engine
                .search(&text, &SearchOptions::new().threshold(0.5))
                .unwrap();
            assert!(
                BOUND_FILLS.with(std::cell::Cell::get) > 0,
                "{kind}: the bound was not filled for {text:?}, so this proved nothing"
            );
            assert!(
                found
                    .iter()
                    .any(|m| m.start == 3 && m.end == text.len() - 3 && m.edits == 1),
                "{kind}: {text:?} gave {found:?}"
            );
        }
    }
}

/// Limits that every pattern carries alike are the engine's: the search takes the path it
/// takes for limits given to the builder, and finds what it finds with them given either way.
#[test]
fn limits_every_pattern_has_alike_are_the_engines() {
    let words = ["ivanov", "petrov", "sidorov", "ivan", "petr", "ivanova"];
    let total = FuzzyLimits::new().edits(1);
    // The same in other words: caps that are no less than the total cap nothing.
    let spelt = FuzzyLimits::new()
        .edits(1)
        .insertions(1)
        .deletions(1)
        .substitutions(1)
        .swaps(1);
    let capped = FuzzyLimits::new().edits(2).substitutions(1);
    let found = |engine: &FuzzyAhoCorasick, text: &str| {
        let mut found: Vec<_> = engine
            .search(text, &SearchOptions::new().threshold(0.5))
            .unwrap()
            .iter()
            .map(|m| {
                (
                    m.start,
                    m.end,
                    m.pattern_index,
                    m.similarity.to_bits(),
                    m.edits,
                )
            })
            .collect();
        found.sort_unstable();
        found
    };
    let texts = ["ivnaov petr", "pertov sidorof ivanovva", "ivn", "x"];
    for (limits, fast) in [(&total, 1), (&spelt, 1), (&capped, 255)] {
        let of_engine = FuzzyAhoCorasickBuilder::new()
            .fuzzy(limits.clone())
            .build(words);
        let of_patterns = FuzzyAhoCorasickBuilder::new()
            .build(words.map(|word| Pattern::from(word).fuzzy(limits.clone())));
        // Some given the one way and the rest the other, and in different words.
        let mixed = FuzzyAhoCorasickBuilder::new().fuzzy(limits.clone()).build(
            words.iter().enumerate().map(|(nth, &word)| {
                if nth % 2 == 0 {
                    Pattern::from(word)
                } else if fast == 1 {
                    Pattern::from(word).fuzzy(spelt.clone())
                } else {
                    Pattern::from(word).fuzzy(limits.clone())
                }
            }),
        );
        for engine in [&of_engine, &of_patterns, &mixed] {
            let profile = &engine.profiles[0];
            assert!(!profile.has_pattern_limits, "{limits:?}");
            assert!(profile.node_limits.is_empty(), "{limits:?}");
            assert_eq!(profile.max_edits_fast, fast, "{limits:?}");
            for text in texts {
                assert_eq!(
                    found(engine, text),
                    found(&of_engine, text),
                    "{limits:?} {text:?}"
                );
            }
        }
    }
    // Limits that differ stay each pattern's own.
    let differing = FuzzyAhoCorasickBuilder::new().build([
        Pattern::from("ivanov").fuzzy(total.clone()),
        Pattern::from("petrov").fuzzy(capped),
    ]);
    assert!(differing.profiles[0].has_pattern_limits);
    // And so does one pattern's beside patterns that have none: those are exact.
    let one = FuzzyAhoCorasickBuilder::new().build([
        Pattern::from("ivanov").fuzzy(total),
        Pattern::from("petrov"),
    ]);
    assert!(one.profiles[0].has_pattern_limits);
    assert_eq!(found(&one, "petrof").len(), 0);
    assert_ne!(found(&one, "ivanof").len(), 0);
}

/// Under limits that stop a state before what it has spent does -- an insertion and a
/// substitution, no deletion -- the bound's table is filled where the automaton is small beside
/// the text and left alone where it is not (`BOUND_STRICT_NODES_PER_GRAPHEME` in `search.rs`),
/// and the search finds the same either way.
#[test]
fn strict_limits_fill_the_bound_of_an_automaton_small_beside_the_text() {
    use crate::search::BOUND_FILLS;
    // Words of ten letters, no two alike in their first three: some 7,000 nodes.
    let mut seed = 0x2545_F491_4F6C_DD1D_u64;
    let mut letter = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        char::from(b'a' + u8::try_from(seed % 20).unwrap())
    };
    let words: Vec<String> = (0..900_u32)
        .map(|at| {
            let head: String = [at / 400, at / 20 % 20, at % 20]
                .iter()
                .map(|&digit| char::from(b'a' + u8::try_from(digit).unwrap()))
                .collect();
            let tail: String = (0..7).map(|_| letter()).collect();
            format!("{head}{tail}")
        })
        .collect();
    let limits = |at: usize| {
        if at % 2 == 0 {
            FuzzyLimits::new().insertions(1).substitutions(1)
        } else {
            FuzzyLimits::new().insertions(1)
        }
    };
    let engine = FuzzyAhoCorasickBuilder::new().build(
        words
            .iter()
            .enumerate()
            .map(|(at, word)| Pattern::from(word.as_str()).fuzzy(limits(at))),
    );
    let options = SearchOptions::new().threshold(0.5);
    // `z` is in no word.
    let substituted = format!("{}z{}", &words[10][..4], &words[10][5..]);
    let inserted = format!("{}z{}", &words[11][..6], &words[11][6..]);

    // Ten letters of text to some 7,000 nodes: the table is not worth its passes.
    BOUND_FILLS.with(|fills| fills.set(0));
    let found = engine.search(&substituted, &options).unwrap();
    assert_eq!(
        BOUND_FILLS.with(std::cell::Cell::get),
        0,
        "the bound was filled for a text of ten letters"
    );
    assert!(
        found
            .iter()
            .any(|m| m.pattern_index == 10 && m.substitutions == 1 && m.edits == 1),
        "{found:?}"
    );
    let alone = found
        .iter()
        .filter(|m| m.pattern_index == 10)
        .map(|m| (m.end - m.start, m.edits))
        .collect::<Vec<_>>();

    // The same words in a text of some forty letters: it is.
    let text = format!("zzzz {substituted} zzzz {inserted} zzzz");
    BOUND_FILLS.with(|fills| fills.set(0));
    let found = engine.search(&text, &options).unwrap();
    assert!(
        BOUND_FILLS.with(std::cell::Cell::get) > 0,
        "the bound was not filled for {text:?}"
    );
    assert_eq!(
        found
            .iter()
            .filter(|m| m.pattern_index == 10)
            .map(|m| (m.end - m.start, m.edits))
            .collect::<Vec<_>>(),
        alone,
        "{found:?}"
    );
    assert!(
        found
            .iter()
            .any(|m| m.pattern_index == 11 && m.insertions == 1 && m.edits == 1),
        "{found:?}"
    );
}

/// A table filled in the middle of a window holds the states already queued to itself (the
/// sift in `search_unsorted_impl`), and the search finds what it finds without: of a few
/// hundred patterns under loose limits, each matches what it matches searched alone, where
/// the table is filled before the first state or not at all.
#[test]
fn a_table_filled_in_a_window_drops_no_match() {
    use crate::search::{BOUND_FILLS, BOUND_SIFTED};
    let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
    let mut letter = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        char::from(b'a' + u8::try_from(seed % 9).unwrap())
    };
    let mut words: Vec<String> = Vec::new();
    while words.len() < 300 {
        let word: String = (0..6 + words.len() % 4).map(|_| letter()).collect();
        if !words.contains(&word) {
            words.push(word);
        }
    }
    // Limits that differ by the pattern, so that they are the patterns' and not the engine's.
    let limits = |at: usize| {
        let limits = FuzzyLimits::new()
            .insertions(2)
            .deletions(1)
            .substitutions(1);
        if at % 2 == 0 { limits.swaps(1) } else { limits }
    };
    let pattern = |at: usize| Pattern::from(words[at].as_str()).fuzzy(limits(at));
    let together = FuzzyAhoCorasickBuilder::new().build((0..words.len()).map(pattern));
    let options = SearchOptions::new().threshold(0.6);
    let text = format!("{} {}x{}", &words[7][1..], &words[20][..3], &words[20][3..]);

    BOUND_FILLS.with(|fills| fills.set(0));
    BOUND_SIFTED.with(|sifted| sifted.set(0));
    let found = together.search(&text, &options).unwrap();
    assert!(
        BOUND_FILLS.with(std::cell::Cell::get) > 0 && BOUND_SIFTED.with(std::cell::Cell::get) > 0,
        "no table was filled in a window with states queued, so this proved nothing"
    );
    let key = |m: &crate::FuzzyMatch| (m.start, m.end, m.edits, m.similarity.to_bits());
    let mut matches = 0;
    for (at, word) in words.iter().enumerate() {
        let alone = FuzzyAhoCorasickBuilder::new().build([pattern(at)]);
        let mut expected: Vec<_> = alone
            .search(&text, &options)
            .unwrap()
            .iter()
            .map(key)
            .collect();
        let mut got: Vec<_> = found
            .iter()
            .filter(|m| m.pattern_index == at)
            .map(key)
            .collect();
        expected.sort_unstable();
        got.sort_unstable();
        assert_eq!(got, expected, "{word:?} in {text:?}");
        matches += got.len();
    }
    assert!(matches >= 2, "{matches} matches");
}

/// Failure links are made for an automaton that has a profile with no edit in it, whichever
/// it is: the exact scan such a profile is searched by finds a pattern that ends another.
#[test]
fn an_exact_profile_beside_a_fuzzy_one_finds_a_pattern_that_ends_another() {
    let mut builder = FuzzyAhoCorasickBuilder::new().fuzzy(FuzzyLimits::new().edits(1));
    let exact = builder.profile(|_| None);
    let engine = builder.build(["abcd", "cd", "bcd"]);
    let spans = |profile| {
        let options = SearchOptions::new().threshold(0.99).profile(profile);
        let mut spans: Vec<_> = engine
            .search("xabcdx", &options)
            .unwrap()
            .iter()
            .filter(|m| m.edits == 0)
            .map(|m| (m.pattern.pattern.clone(), m.start, m.end))
            .collect();
        spans.sort();
        spans
    };
    let all = vec![
        ("abcd".to_owned(), 1, 5),
        ("bcd".to_owned(), 2, 5),
        ("cd".to_owned(), 3, 5),
    ];
    assert_eq!(spans(exact), all);
    assert_eq!(spans(crate::ProfileId::DEFAULT), all);
}

/// A table of few rows is not filled for a text whose windows queue next to nothing -- two
/// letters, in an automaton of thousands of nodes -- and is for a text whose windows do; what
/// is found is each pattern's own either way.
#[test]
fn a_table_of_few_rows_waits_for_a_window_that_is_heavy() {
    use crate::search::{BOUND_FILLS, BOUND_SPARSE};
    let mut seed = 0xD1B5_4A32_D192_ED03_u64;
    let mut letter = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        char::from(b'a' + u8::try_from(seed % 9).unwrap())
    };
    let mut words: Vec<String> = Vec::new();
    while words.len() < 400 {
        let word: String = (0..12 + words.len() % 3).map(|_| letter()).collect();
        if !words.contains(&word) {
            words.push(word);
        }
    }
    let limits = |at: usize| {
        let limits = FuzzyLimits::new()
            .insertions(2)
            .deletions(1)
            .substitutions(1);
        if at % 2 == 0 { limits.swaps(1) } else { limits }
    };
    let pattern = |at: usize| Pattern::from(words[at].as_str()).fuzzy(limits(at));
    let together = FuzzyAhoCorasickBuilder::new().build((0..words.len()).map(pattern));
    let options = SearchOptions::new().threshold(0.6);
    let key = |m: &crate::FuzzyMatch| (m.start, m.end, m.edits, m.similarity.to_bits());
    let long = format!("{} {}x{}", &words[7][1..], &words[20][..5], &words[20][5..]);
    for (text, filled) in [("ab", false), (long.as_str(), true)] {
        BOUND_FILLS.with(|fills| fills.set(0));
        BOUND_SPARSE.with(|sparse| sparse.set(0));
        let found = together.search(text, &options).unwrap();
        assert_eq!(
            BOUND_FILLS.with(std::cell::Cell::get) > 0,
            filled,
            "the table for {text:?}"
        );
        // Of few rows where it is filled, or this proved nothing of such a table.
        assert_eq!(BOUND_SPARSE.with(std::cell::Cell::get) > 0, filled);
        let mut matches = 0;
        for (at, word) in words.iter().enumerate() {
            let alone = FuzzyAhoCorasickBuilder::new().build([pattern(at)]);
            let mut expected: Vec<_> = alone
                .search(text, &options)
                .unwrap()
                .iter()
                .map(key)
                .collect();
            let mut got: Vec<_> = found
                .iter()
                .filter(|m| m.pattern_index == at)
                .map(key)
                .collect();
            expected.sort_unstable();
            got.sort_unstable();
            assert_eq!(got, expected, "{word:?} in {text:?}");
            matches += got.len();
        }
        assert_eq!(matches >= 2, filled, "{matches} matches in {text:?}");
    }
}

/// The nodes within reach whatever the text are counted by the limits of the patterns through
/// each (`LimitProfile::within_limit`): a few short patterns that allow many edits leave a
/// large automaton of long ones, which allow few, its table of few rows.
#[test]
fn a_few_loose_patterns_leave_a_large_automaton_its_table_of_few_rows() {
    use crate::search::{BOUND_FILLS, BOUND_SPARSE};
    let mut seed = 0xA076_1D64_78BD_642F_u64;
    let mut letter = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        char::from(b'a' + u8::try_from(seed % 9).unwrap())
    };
    let mut words: Vec<String> = Vec::new();
    while words.len() < 400 {
        let word: String = (0..9).map(|_| letter()).collect();
        if !words.contains(&word) {
            words.push(word);
        }
    }
    for short in ["abcd", "dcba", "bbdd"] {
        words.push(short.to_owned());
    }
    // Three edits of any kind for the long, six of four kinds for the short.
    let limits = |word: &str| {
        if word.len() > 4 {
            FuzzyLimits::new().edits(3)
        } else {
            FuzzyLimits::new()
                .insertions(3)
                .deletions(1)
                .substitutions(1)
                .swaps(1)
        }
    };
    let pattern = |word: &String| Pattern::from(word.as_str()).fuzzy(limits(word));
    let together = FuzzyAhoCorasickBuilder::new().build(words.iter().map(pattern));

    // The root and its nine children and theirs are within three edits, and so are the nodes
    // three letters deep; those of the short patterns four deep are within their six.
    let profile = &together.profiles[0];
    let nodes = together.nodes.len();
    let within = profile.within_limit as usize;
    assert!(nodes >= 2048, "{nodes} nodes");
    assert!(
        (91..nodes / 4).contains(&within),
        "{within} of {nodes} nodes within their limits"
    );

    let options = SearchOptions::new().threshold(0.6);
    let key = |m: &crate::FuzzyMatch| (m.start, m.end, m.edits, m.similarity.to_bits());
    let text = format!("{} {}x{}", &words[7][1..], &words[20][..5], &words[20][5..]);
    BOUND_FILLS.with(|fills| fills.set(0));
    BOUND_SPARSE.with(|sparse| sparse.set(0));
    let found = together.search(&text, &options).unwrap();
    assert!(
        BOUND_SPARSE.with(std::cell::Cell::get) > 0,
        "the table was not one of few rows ({} filled)",
        BOUND_FILLS.with(std::cell::Cell::get)
    );
    let mut matches = 0;
    for (at, word) in words.iter().enumerate() {
        let alone = FuzzyAhoCorasickBuilder::new().build([pattern(word)]);
        let mut expected: Vec<_> = alone
            .search(&text, &options)
            .unwrap()
            .iter()
            .map(key)
            .collect();
        let mut got: Vec<_> = found
            .iter()
            .filter(|m| m.pattern_index == at)
            .map(key)
            .collect();
        expected.sort_unstable();
        got.sort_unstable();
        assert_eq!(got, expected, "{word:?} in {text:?}");
        matches += got.len();
    }
    assert!(matches >= 2, "{matches} matches");
}

/// Several graphemes of the text inserted in a row, under limits that allow nothing else: every
/// node of the pattern's path past them is one a state gets to and completes the pattern from
/// by those insertions alone, wherever in the pattern they fall, and none is left out of the
/// bound's table (the insertions taken by doubling in `reachable_in`).
#[test]
fn insertions_in_a_row_keep_the_nodes_on_their_path() {
    use crate::search::{BOUND_FILLS, BOUND_SPARSE};
    // (The longer pattern for the more insertions: the table is one of few rows where few of
    // the nodes are within the edits allowed of the root.)
    for (pattern, allowed) in [
        ("abcdefghijkl", 2u8),
        ("abcdefghijkl", 3),
        ("abcdefghijklmnopqrstuvwy", 5),
    ] {
        let engine = FuzzyAhoCorasickBuilder::new()
            .build([Pattern::from(pattern).fuzzy(FuzzyLimits::new().insertions(allowed))]);
        for inserted in 2..=usize::from(allowed) {
            for at in 1..pattern.len() {
                // Among other words, so that the match is neither at the text's start nor end.
                let text = format!(
                    "zz {}{}{} zz",
                    &pattern[..at],
                    "x".repeat(inserted),
                    &pattern[at..]
                );
                BOUND_FILLS.with(|fills| fills.set(0));
                BOUND_SPARSE.with(|sparse| sparse.set(0));
                let found = engine
                    .search(&text, &SearchOptions::new().threshold(0.5))
                    .unwrap();
                assert!(
                    BOUND_SPARSE.with(std::cell::Cell::get) > 0,
                    "{allowed} allowed: no table of few rows for {text:?}, so this proved nothing"
                );
                assert!(
                    found.iter().any(|m| m.start == 3
                        && m.end == text.len() - 3
                        && usize::from(m.insertions) == inserted
                        && usize::from(m.edits) == inserted),
                    "{allowed} allowed: {text:?} gave {found:?}"
                );
            }
        }
    }
}

/// A text of more kinds of grapheme than the table they are numbered in starts with (see
/// `FillScratch`), most of them no letter of the automaton and half of them outside ASCII:
/// each is told apart, and the patterns are found where they are with the edits they take.
#[test]
fn a_text_of_many_kinds_of_grapheme_is_searched_as_any() {
    use crate::search::BOUND_FILLS;
    let filler: String = ('!'..='~')
        .filter(|c| !c.is_ascii_alphabetic())
        .chain('а'..='я')
        .chain('α'..='ω')
        .collect();
    assert!(filler.chars().count() > 80);
    for (patterns, written) in [
        (["приветствие", "мирный"], ["привтствие", "миирный"]),
        (["greetings", "worlds"], ["greeings", "wxrlds"]),
    ] {
        let engine = FuzzyAhoCorasickBuilder::new()
            .fuzzy(FuzzyLimits::new().edits(2))
            .build(patterns);
        let text = format!("{filler} {} {filler} {} {filler}", written[0], written[1]);
        BOUND_FILLS.with(|fills| fills.set(0));
        let found = engine
            .search(&text, &SearchOptions::new().threshold(0.6))
            .unwrap();
        assert!(
            BOUND_FILLS.with(std::cell::Cell::get) > 0,
            "no table for {patterns:?}"
        );
        for (pattern, written) in patterns.iter().zip(written) {
            let at = text.find(&format!(" {written} ")).unwrap() + 1;
            assert!(
                found.iter().any(|m| m.pattern.pattern == *pattern
                    && m.start == at
                    && m.end == at + written.len()
                    && m.edits == 1),
                "{pattern:?} as {written:?}: {:?}",
                found
                    .iter()
                    .map(|m| (&m.pattern.pattern, m.start, m.end, m.edits))
                    .collect::<Vec<_>>()
            );
        }
    }
}

/// A window the bound's table has no match start in is not entered: the root is not queued for
/// it to be taken and dropped. What is found is what the search finds with every window
/// entered -- each pattern where it is, with the edits it takes.
#[test]
fn a_window_no_match_starts_in_is_not_entered() {
    use crate::search::{BOUND_FILLS, BOUND_WINDOWS_SKIPPED};
    let engine = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(2))
        .build(["greetings", "worlds"]);
    let text = "zzzz greeings zzzz wxrlds zzzz";
    BOUND_FILLS.with(|fills| fills.set(0));
    BOUND_WINDOWS_SKIPPED.with(|skipped| skipped.set(0));
    let found = engine
        .search(text, &SearchOptions::new().threshold(0.6))
        .unwrap();
    let skipped = BOUND_WINDOWS_SKIPPED.with(std::cell::Cell::get);
    assert!(BOUND_FILLS.with(std::cell::Cell::get) > 0, "no table");
    // Most of them: no match starts among the `z`s. And not all: two do start.
    assert!(
        (text.len() as u64 / 2..text.len() as u64 - 1).contains(&skipped),
        "{skipped} of {} windows not entered",
        text.len()
    );
    for (pattern, written) in [("greetings", "greeings"), ("worlds", "wxrlds")] {
        let at = text.find(written).unwrap();
        assert!(
            found.iter().any(|m| m.pattern.pattern == pattern
                && m.start == at
                && m.end == at + written.len()
                && m.edits == 1),
            "{pattern:?}: {:?}",
            found
                .iter()
                .map(|m| (&m.pattern.pattern, m.start, m.end, m.edits))
                .collect::<Vec<_>>()
        );
    }
}

/// The states of a window are looked up among those seen once it has queued more than a few
/// (`DEDUP_FROM_QUEUED`): a text of one letter over, where every state is met again and again,
/// is still searched in the states it has and not in the ways to them -- and every place the
/// pattern is, is found.
#[test]
fn a_window_of_many_states_drops_those_seen_before() {
    use crate::search::STATES_SEEN_BEFORE;
    let engine = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(4))
        .build(["aaaaaaaaaa"]);
    let text = "a".repeat(60);
    STATES_SEEN_BEFORE.with(|seen| seen.set(0));
    let found = engine
        .search(&text, &SearchOptions::new().threshold(0.6))
        .unwrap();
    assert!(
        STATES_SEEN_BEFORE.with(std::cell::Cell::get) > 1000,
        "next to no state was dropped as seen before"
    );
    for start in 0..=50 {
        assert!(
            found
                .iter()
                .any(|m| m.start == start && m.end == start + 10 && m.edits == 0),
            "the pattern at {start}"
        );
    }
}

/// A table with a row for every node has its letters worked out the plain way for a text of a
/// few graphemes, and by the text's kinds of grapheme for a longer one (`FILL_DIRECT_GRAPHEMES`):
/// either way each pattern is found where it is, with the edits it takes.
#[test]
fn the_letters_of_a_full_table_are_worked_out_either_way() {
    use crate::search::{BOUND_DIRECT, BOUND_FILLS, BOUND_SPARSE};
    let engine = FuzzyAhoCorasickBuilder::new()
        .fuzzy(FuzzyLimits::new().edits(3))
        .build(["hello", "world", "help"]);
    for (text, direct) in [
        ("helo wxrld", true),
        ("and so we say helo to the whole wxrld and hlp", false),
    ] {
        BOUND_FILLS.with(|fills| fills.set(0));
        BOUND_SPARSE.with(|sparse| sparse.set(0));
        BOUND_DIRECT.with(|direct| direct.set(0));
        let found = engine
            .search(text, &SearchOptions::new().threshold(0.6))
            .unwrap();
        assert!(
            BOUND_FILLS.with(std::cell::Cell::get) > 0,
            "no table for {text:?}"
        );
        assert_eq!(
            BOUND_SPARSE.with(std::cell::Cell::get),
            0,
            "a table of few rows"
        );
        assert_eq!(
            BOUND_DIRECT.with(std::cell::Cell::get) > 0,
            direct,
            "the way the letters of {text:?} were worked out"
        );
        for (pattern, written) in [("hello", "helo"), ("world", "wxrld")] {
            let at = text.find(written).unwrap();
            assert!(
                found.iter().any(|m| m.pattern.pattern == pattern
                    && m.start == at
                    && m.end == at + written.len()
                    && m.edits == 1),
                "{pattern:?} in {text:?}: {:?}",
                found
                    .iter()
                    .map(|m| (&m.pattern.pattern, m.start, m.end, m.edits))
                    .collect::<Vec<_>>()
            );
        }
    }
}

/// Under a beam every state taken is looked up among those seen, however few its window has
/// queued: a beam chooses among the states queued, so they are to be what they were. With no
/// beam the states of a window this small are not looked up (`DEDUP_FROM_QUEUED`) -- nor
/// under an automatic beam that has not come, which is no beam; the windows left to one that
/// has are under a beam. Each way the pattern is found where it is.
#[test]
fn under_a_beam_the_states_of_a_small_window_are_looked_up() {
    use crate::search::STATES_SEEN_BEFORE;
    type Beamed = fn(FuzzyAhoCorasickBuilder) -> FuzzyAhoCorasickBuilder;
    let seen_before = |beamed: Beamed, text: &str| {
        let engine = beamed(FuzzyAhoCorasickBuilder::new().fuzzy(FuzzyLimits::new().edits(2)))
            .build(["abc"]);
        STATES_SEEN_BEFORE.with(|seen| seen.set(0));
        let found = engine
            .search(text, &SearchOptions::new().threshold(0.5))
            .unwrap();
        let at = text.find("abc").unwrap();
        assert!(
            found
                .iter()
                .any(|m| m.start == at && m.end == at + 3 && m.edits == 0),
            "the pattern is not found in {text:?}"
        );
        STATES_SEEN_BEFORE.with(std::cell::Cell::get)
    };
    for text in ["abc", "xabc"] {
        assert_eq!(
            seen_before(|builder| builder, text),
            0,
            "looked up with no beam"
        );
        assert!(
            seen_before(|builder| builder.beam_width(1000), text) > 0,
            "not looked up under a beam"
        );
        assert_eq!(
            seen_before(|builder| builder.auto_beam(1_000_000, 1000), text),
            0,
            "looked up under a beam that has not come"
        );
    }
    // The budget is spent by the first window: those after it, where the pattern is, are
    // under the beam.
    assert!(
        seen_before(|builder| builder.auto_beam(0, 1000), "xabc") > 0,
        "not looked up under a beam that has come"
    );
}

/// What a search found, sorted: where each match starts and ends, its pattern, its edits and
/// its similarity to the bit.
fn found_sorted(
    engine: &FuzzyAhoCorasick,
    text: &str,
    threshold: f32,
) -> Vec<(usize, usize, usize, u8, u32)> {
    let mut found: Vec<_> = engine
        .search(text, &SearchOptions::new().threshold(threshold))
        .unwrap()
        .iter()
        .map(|m| {
            (
                m.start,
                m.end,
                m.pattern_index,
                m.edits,
                m.similarity.to_bits(),
            )
        })
        .collect();
    found.sort_unstable();
    found
}

/// The patterns, the text and the threshold of the tests of the automatic beam below: three
/// edits at a low threshold, where a beam of two states loses most of what there is to find.
const AUTO_BEAM_PATTERNS: [&str; 6] = ["hello", "world", "help", "held", "shell", "yellow"];
const AUTO_BEAM_TEXT: &str = "hello wxrld and hlp, a shel of yelow helo";
const AUTO_BEAM_THRESHOLD: f32 = 0.5;

/// An automatic beam whose budget is not spent is no beam: the search is the one an automaton
/// with none makes -- the same matches in the same order, by the same states, with the
/// completion bound's table -- and not, as it was, a search without the table and with every
/// state queued before it is held to its ceiling, four times as long for the caution.
#[test]
fn an_automatic_beam_not_spent_is_the_search_with_no_beam() {
    use crate::search::{BOUND_FILLS, SEARCH_PARTS, STATES_SEEN_BEFORE};
    let fuzzy = |edits| FuzzyAhoCorasickBuilder::new().fuzzy(FuzzyLimits::new().edits(edits));
    let counted = |engine: &FuzzyAhoCorasick| {
        for counter in [&BOUND_FILLS, &SEARCH_PARTS, &STATES_SEEN_BEFORE] {
            counter.with(|count| count.set(0));
        }
        // (As found, in the order found.)
        let found: Vec<_> = engine
            .search(
                AUTO_BEAM_TEXT,
                &SearchOptions::new().threshold(AUTO_BEAM_THRESHOLD),
            )
            .unwrap()
            .iter()
            .map(|m| {
                (
                    m.start,
                    m.end,
                    m.pattern_index,
                    m.edits,
                    m.similarity.to_bits(),
                )
            })
            .collect();
        (
            found,
            BOUND_FILLS.with(std::cell::Cell::get),
            SEARCH_PARTS.with(std::cell::Cell::get),
            STATES_SEEN_BEFORE.with(std::cell::Cell::get),
        )
    };
    // One edit, whose states that have made it are walked in place where there is no beam,
    // and three, which have the table.
    for edits in [1, 3] {
        let (plain, fills, parts, seen) = counted(&fuzzy(edits).build(AUTO_BEAM_PATTERNS));
        assert_eq!(fills > 0, edits == 3, "{edits} edits: the table");
        assert_eq!(parts, 1);
        let (unspent, unspent_fills, unspent_parts, unspent_seen) = counted(
            &fuzzy(edits)
                .auto_beam(usize::MAX, 2)
                .build(AUTO_BEAM_PATTERNS),
        );
        assert_eq!(
            unspent, plain,
            "{edits} edits: other matches, or in another order"
        );
        assert_eq!(unspent_fills, fills, "{edits} edits: the table");
        assert_eq!(unspent_parts, 1, "{edits} edits: a search in parts");
        assert_eq!(unspent_seen, seen, "{edits} edits: other states");
    }
}

/// An automatic beam whose budget is spent leaves the windows that remain to the beam: what
/// the search finds is what the search with no beam finds in the windows up to some one, and
/// what a search under that beam finds in those from it on -- each match once. The window is
/// the second for a budget of no states, later for a larger budget, and none for one that is
/// not spent; and the text is searched in two parts at most.
#[test]
fn an_automatic_beam_spent_leaves_the_windows_left_to_the_beam() {
    use crate::search::{BOUND_FILLS, SEARCH_PARTS};
    const WIDTH: usize = 2;
    let fuzzy = || FuzzyAhoCorasickBuilder::new().fuzzy(FuzzyLimits::new().edits(3));
    let (text, threshold) = (AUTO_BEAM_TEXT, AUTO_BEAM_THRESHOLD);
    let plain = found_sorted(&fuzzy().build(AUTO_BEAM_PATTERNS), text, threshold);
    let beamed = found_sorted(
        &fuzzy().beam_width(WIDTH).build(AUTO_BEAM_PATTERNS),
        text,
        threshold,
    );
    let in_window = |found: &[(usize, usize, usize, u8, u32)], window: usize| {
        found.iter().filter(|m| m.0 == window).count()
    };
    // The beam loses matches of the first window, of the second and of later ones, and keeps
    // some of the second: so where the beam came is told by what is found.
    assert!(in_window(&beamed, 0) < in_window(&plain, 0));
    assert!(in_window(&beamed, 1) < in_window(&plain, 1) && in_window(&beamed, 1) > 0);
    assert!((2..text.len()).any(|w| in_window(&beamed, w) < in_window(&plain, w)));

    // The windows the beam may have come at, for what a search found: `k` where it is the
    // search with no beam before window `k` and the search under the beam from it on.
    let came_at = |found: &[(usize, usize, usize, u8, u32)]| -> Vec<usize> {
        (0..=text.len())
            .filter(|&k| {
                let mut both: Vec<_> = plain
                    .iter()
                    .filter(|m| m.0 < k)
                    .chain(beamed.iter().filter(|m| m.0 >= k))
                    .copied()
                    .collect();
                both.sort_unstable();
                both == found
            })
            .collect()
    };
    let mut before = 0;
    let mut within = false;
    for budget in [0, 100, 300, 1000, 5000, usize::MAX] {
        let engine = fuzzy().auto_beam(budget, WIDTH).build(AUTO_BEAM_PATTERNS);
        BOUND_FILLS.with(|fills| fills.set(0));
        SEARCH_PARTS.with(|parts| parts.set(0));
        let found = found_sorted(&engine, text, threshold);
        let fills = BOUND_FILLS.with(std::cell::Cell::get);
        let parts = SEARCH_PARTS.with(std::cell::Cell::get);
        let at = came_at(&found);
        assert!(
            !at.is_empty(),
            "budget {budget}: neither search's matches, window by window"
        );
        assert!(
            at[0] >= before,
            "budget {budget}: the beam came at {at:?}, sooner than for a smaller budget"
        );
        before = at[0];
        within |= at[0] > 1 && at[at.len() - 1] < text.len() - 1;
        // One table, the search's with no beam: the part under the beam fills none.
        assert_eq!(fills, 1, "budget {budget}: tables filled");
        match budget {
            0 => {
                assert_eq!(at, [1], "the first window alone is before the beam");
                assert_eq!(parts, 2, "budget {budget}: parts");
            }
            usize::MAX => {
                assert!(at.contains(&text.len()), "a beam that never came: {at:?}");
                assert_eq!(parts, 1, "budget {budget}: parts");
            }
            _ => assert!(parts <= 2, "budget {budget}: {parts} parts"),
        }
    }
    assert!(
        within,
        "no budget had the beam come in the middle of the text"
    );
}
