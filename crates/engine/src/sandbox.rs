/// 命令沙箱内置的网络白名单（包管理器与代码托管）。
pub const BUILTIN_DOMAINS: &[&str] = &[
    "registry.npmjs.org", "crates.io", "index.crates.io", "static.crates.io",
    "static.rust-lang.org", "github.com", "pypi.org", "files.pythonhosted.org",
    // Go：模块代理和校验库（下载依赖、校验哈希）
    "proxy.golang.org", "sum.golang.org",
];
