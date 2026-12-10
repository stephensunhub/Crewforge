//! 从测试命令的完整输出里认出每条用例的结果。
//! 测试名里带用例编号（连字符也可以写成下划线，前面的 `C-` 也可以省掉，比如 Rust 函数名 `小镇迷宫_002_开局状态`）；
//! 一条用例可能有多个测试，任一失败就是失败。
//! 只认逐条列出测试的输出：cargo test、Playwright 的 list 报告、Vitest 的 verbose 报告、pytest -v；
//! Python unittest 不带 -v 时只列失败的（`FAIL: test_…`、`ERROR: test_…`），通过的判不出来。
//! Vitest 默认只列文件和失败的测试，通过的看不到，所以对它的通过判不出来（结果是“没有结果”）。

use std::collections::BTreeMap;

pub const PASSED: &str = "通过";
pub const FAILED: &str = "失败";
/// 跑过了，但输出里找不到这条用例的通过或失败
pub const UNKNOWN: &str = "没有结果";

const FAIL_MARKS: &[&str] = &["FAILED", "FAIL ", "FAIL: ", "ERROR: ", "✗", "✘", "×", " ... failed", "(failed)"];
const PASS_MARKS: &[&str] = &[" ... ok", "✓", "✔", "PASSED", "(passed)"];

/// `ids` 里每条用例一个结果。
pub fn parse(output: &str, ids: &[String]) -> BTreeMap<String, &'static str> {
    ids.iter()
        .map(|id| {
            let (mut failed, mut passed) = (false, false);
            for line in output.lines().filter(|l| mentions(l, id)) {
                if FAIL_MARKS.iter().any(|m| line.contains(m)) {
                    failed = true;
                } else if PASS_MARKS.iter().any(|m| line.contains(m)) {
                    passed = true;
                }
            }
            let result = if failed { FAILED } else if passed { PASSED } else { UNKNOWN };
            (id.clone(), result)
        })
        .collect()
}

/// 这一行里有没有这条用例的编号：`C-退款-001`、`C_退款_001`，或省掉前缀的 `退款_001`/`退款-001`（后面不能紧跟数字，免得 001 认成 0011）。
pub fn mentions(line: &str, id: &str) -> bool {
    if line.contains(id) || line.contains(&id.replace('-', "_")) {
        return true;
    }
    let Some(bare) = id.strip_prefix("C-") else { return false };
    [bare.to_string(), bare.replace('-', "_")].iter().any(|b| {
        line.match_indices(b.as_str()).any(|(at, _)| !line[at + b.len()..].starts_with(|c: char| c.is_ascii_digit()))
    })
}

/// 输出里有没有出现这条用例的编号（不管通过没有）。
pub fn appears(output: &str, id: &str) -> bool {
    output.lines().any(|l| mentions(l, id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn cargo_playwright_vitest_and_pytest_lines_are_recognised() {
        let output = "\
test 用例_C_退款_001_可退款 ... ok
test C_退款_002_超期 ... FAILED
  ✓  1 [chromium] › e2e/a.spec.ts:3:1 › C-骨架-001 打开页面 (120ms)
  ✘  2 [chromium] › e2e/a.spec.ts:9:1 › C-骨架-002 按键 (30ms)
 ✓ src/x.test.ts > C-骨架-003 松开按键 2ms
tests/test_a.py::test_C_订单_001 PASSED
failures:
    C_退款_002_超期
";
        let r = parse(output, &ids(&["C-退款-001", "C-退款-002", "C-骨架-001", "C-骨架-002", "C-骨架-003", "C-订单-001", "C-没有-009"]));
        assert_eq!(r["C-退款-001"], PASSED);
        assert_eq!(r["C-退款-002"], FAILED);
        assert_eq!(r["C-骨架-001"], PASSED);
        assert_eq!(r["C-骨架-002"], FAILED);
        assert_eq!(r["C-骨架-003"], PASSED);
        assert_eq!(r["C-订单-001"], PASSED);
        assert_eq!(r["C-没有-009"], UNKNOWN, "输出里没出现的不能算通过");
    }

    #[test]
    fn one_failing_test_makes_the_case_fail_and_detail_lines_are_ignored() {
        let output = "test C_a_001_x ... ok\ntest C_a_001_y ... FAILED\n---- C_a_001_y stdout ----\nthread panicked\n";
        assert_eq!(parse(output, &ids(&["C-a-001"]))["C-a-001"], FAILED);
        // 只有说明行（没有通过或失败的标记）不算结果
        assert_eq!(parse("---- C_a_001_y stdout ----\n", &ids(&["C-a-001"]))["C-a-001"], UNKNOWN);
    }

    #[test]
    fn the_case_prefix_may_be_left_out_but_numbers_must_not_run_on() {
        let output = "test 小镇迷宫_002_开局状态 ... ok\ntest 小镇迷宫_0021_别的 ... FAILED\n";
        let r = parse(output, &ids(&["C-小镇迷宫-002", "C-小镇迷宫-0021", "C-小镇迷宫-003"]));
        assert_eq!(r["C-小镇迷宫-002"], PASSED, "省掉 C- 前缀也认");
        assert_eq!(r["C-小镇迷宫-0021"], FAILED);
        assert_eq!(r["C-小镇迷宫-003"], UNKNOWN);
        assert!(!mentions("test 小镇迷宫_0021_别的 ... FAILED", "C-小镇迷宫-002"), "002 不能认成 0021");
        assert!(appears(output, "C-小镇迷宫-002") && !appears(output, "C-小镇迷宫-003"));
    }

    #[test]
    fn python_unittest_failures_are_recognised() {
        let out = "F.\n======================================================================\nFAIL: test_C_退款_001 (test_a.T.test_C_退款_001)\n----------------------------------------------------------------------\nERROR: test_订单_002_下单 (test_b.O.test_订单_002_下单)\nRan 3 tests in 0.001s\n\nFAILED (failures=1, errors=1)\n";
        let got = parse(out, &ids(&["C-退款-001", "C-订单-002", "C-订单-003"]));
        assert_eq!((got["C-退款-001"], got["C-订单-002"], got["C-订单-003"]), (FAILED, FAILED, UNKNOWN));
    }
}
