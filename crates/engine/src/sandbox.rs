//! 命令沙箱的网络白名单：内置域名、用户输入的规整，以及共享托管域名的风险提醒。

use anyhow::{Result, bail};

/// 命令沙箱内置的网络白名单（包管理器与代码托管）。
pub const BUILTIN_DOMAINS: &[&str] = &[
    "registry.npmjs.org", "crates.io", "index.crates.io", "static.crates.io",
    "static.rust-lang.org", "github.com", "pypi.org", "files.pythonhosted.org",
    // Go：模块代理和校验库（下载依赖、校验哈希）
    "proxy.golang.org", "sum.golang.org",
];

/// 内置名单里能用本机凭据推代码的域名。没有审批通道的引擎（Codex、Antigravity）拦不住 `git push`，只能不放行。
pub const PUSH_HOSTS: &[&str] = &["github.com"];

/// 共享托管类域名：不是某个项目专用的，任何人都能在上面放东西。
const SHARED_HOSTS: &[&str] = &[
    "storage.googleapis.com", "amazonaws.com", "github.io", "githubusercontent.com", "blob.core.windows.net",
    "cloudfront.net", "herokuapp.com", "vercel.app", "netlify.app", "web.app", "firebaseapp.com",
    "pastebin.com", "dropbox.com", "drive.google.com", "workers.dev", "pages.dev", "ngrok.io", "trycloudflare.com",
];

/// 规整用户输入的域名：去掉协议、路径、端口，转小写；只接受普通主机名（可以以 `*.` 开头）。
pub fn normalize_domain(input: &str) -> Result<String> {
    let mut d = input.trim().to_lowercase();
    for p in ["https://", "http://"] {
        if let Some(r) = d.strip_prefix(p) { d = r.to_string(); }
    }
    d = d.split(['/', '?', '#']).next().unwrap_or("").to_string();
    if let Some((h, port)) = d.rsplit_once(':') {
        if port.chars().all(|c| c.is_ascii_digit()) { d = h.to_string(); }
    }
    let body = d.strip_prefix("*.").unwrap_or(&d);
    let ok = !body.is_empty() && body.len() <= 253 && body.contains('.')
        && body.split('.').all(|l| !l.is_empty() && l.len() <= 63 && !l.starts_with('-') && !l.ends_with('-') && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
    if !ok {
        bail!("域名格式不对：{input}（只填主机名，例如 proxy.golang.org，可以以 *. 开头）");
    }
    if body.chars().all(|c| c.is_ascii_digit() || c == '.') {
        bail!("不支持直接填 IP 地址");
    }
    Ok(d)
}

/// 共享托管域名的风险提醒；不是共享托管域名返回 None。
pub fn shared_host_warning(domain: &str) -> Option<String> {
    let d = domain.trim_start_matches("*.");
    SHARED_HOSTS.iter().find(|s| d == **s || d.ends_with(&format!(".{s}"))).map(|s| format!(
        "{s} 是共享托管域名：任何人都能往上面放内容，也能往上面上传。放进白名单后，沙箱里的命令可以把工作区里的代码传到任意存储桶或页面。只在确实需要、并且信任要执行的任务时才加。"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domains_are_normalized_and_validated() {
        assert_eq!(normalize_domain(" HTTPS://Proxy.Golang.org:443/foo?x=1 ").unwrap(), "proxy.golang.org");
        assert_eq!(normalize_domain("*.example.com").unwrap(), "*.example.com");
        for bad in ["", "localhost", "a b.com", "-x.com", "http://", "1.2.3.4", "foo..com", "ex ample.com"] {
            assert!(normalize_domain(bad).is_err(), "{bad} 应该被拒绝");
        }
    }

    #[test]
    fn shared_hosts_get_a_warning_but_dedicated_ones_do_not() {
        assert!(shared_host_warning("storage.googleapis.com").unwrap().contains("共享托管"));
        assert!(shared_host_warning("my-bucket.s3.amazonaws.com").is_some(), "子域名同样提醒");
        assert!(shared_host_warning("foo.github.io").is_some());
        assert!(shared_host_warning("proxy.golang.org").is_none() && shared_host_warning("crates.io").is_none());
    }
}
