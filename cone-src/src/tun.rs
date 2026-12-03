// TUN / DNS 设置管理
//
// tun.yaml 是顶层共享的 TUN 全局设置, 在订阅 update / sub use / tun on 时
// 注入到各订阅 config.yaml (幂等)。
//
// 设计目标:
// - TUN 接管 IPv4 + IPv6, 海外流量 (含 v6) 才能按 GEOIP 规则走代理。
// - 国内域名在 DNS 层只返回 A (无 AAAA), 微信等 App 走 IPv4 直连,
//   不会因为残缺 v6 链路上的「TUN 本地代答握手」而失去 IPv4 回退。
// - 代理域名返回 fake A/AAAA, 由 mihomo 把域名交给代理端解析,
//   既避免本地 DNS 污染, 也让海外 v6 走代理。

use crate::cmds::die;

const DNS_BLOCK: &str = r#"dns:
    default-nameserver:
        - 223.5.5.5
        - 119.29.29.29
    enable: true
    enhanced-mode: fake-ip
    fake-ip-filter-mode: rule
    fake-ip-filter:
        - RULE-SET,proxy-domain,fake-ip
        - MATCH,real-ip
    fake-ip-range: 198.18.0.0/15
    fake-ip-range6: fdfe:dcba:9876::1/64
    ipv6: true
    listen: 127.0.0.1:7874
    nameserver:
        - 'udp://223.5.5.5#disable-ipv6=true'
        - 'udp://119.29.29.29#disable-ipv6=true'
    proxy-server-nameserver:
        - udp://223.5.5.5
    use-hosts: true
    use-system-hosts: false"#;

const PROVIDER_BLOCK: &str = r#"rule-providers:
    proxy-domain:
        type: http
        behavior: domain
        format: yaml
        url: https://raw.githubusercontent.com/Loyalsoldier/clash-rules/release/proxy.txt
        path: ./ruleset/proxy-domain.yaml
        interval: 86400
    cn-ip4:
        type: http
        behavior: ipcidr
        format: text
        url: https://raw.githubusercontent.com/gaoyifan/china-operator-ip/ip-lists/china.txt
        path: ./ruleset/cn-ip4.txt
        interval: 86400
    cn-ip6:
        type: http
        behavior: ipcidr
        format: text
        url: https://raw.githubusercontent.com/gaoyifan/china-operator-ip/ip-lists/china6.txt
        path: ./ruleset/cn-ip6.txt
        interval: 86400"#;

const PROVIDERS: [(&str, &str, &str, &str, &str); 3] = [
    (
        "proxy-domain",
        "domain",
        "yaml",
        "https://raw.githubusercontent.com/Loyalsoldier/clash-rules/release/proxy.txt",
        "proxy-domain.yaml",
    ),
    (
        "cn-ip4",
        "ipcidr",
        "text",
        "https://raw.githubusercontent.com/gaoyifan/china-operator-ip/ip-lists/china.txt",
        "cn-ip4.txt",
    ),
    (
        "cn-ip6",
        "ipcidr",
        "text",
        "https://raw.githubusercontent.com/gaoyifan/china-operator-ip/ip-lists/china6.txt",
        "cn-ip6.txt",
    ),
];

/// 默认 tun.yaml 模板。tun: 段第一行必须是 enable —— cone-cli tun on/off
/// 按行翻转紧邻 `tun:` 下一行的 enable 值 (见 cmds::flip_tun_in_config)。
const DEFAULT_TUN_YAML: &str = r#"# cone-cli TUN 全局设置 (顶层共享; 订阅 update / sub use / tun on 时自动注入各订阅 config.yaml)
#
# ipv6: true —— TUN 接管 IPv4 + IPv6, 海外 v6 才能按 GEOIP 规则走代理。
# 国内域名由 DNS 只返回 A (见 config 的 nameserver #disable-ipv6=true),
# 微信等 App 走 IPv4 直连, 不受 v6 链路抖动影响。
ipv6: true
tun:
  enable: false
  auto-route: true
  auto-detect-interface: true
  inet6-address: [fdfe:dcba:9877::1/126]
  dns-hijack: [any:53]
"#;

/// tun.yaml 不存在时用默认模板创建; 已存在时把托管键迁移到当前设计
/// (保留 enable 等人为设置)。返回是否新建。
pub fn ensure_tun_yaml(conf_dir: &str) -> bool {
    let tun_yaml = format!("{conf_dir}/tun.yaml");
    if !std::path::Path::new(&tun_yaml).exists() {
        std::fs::write(&tun_yaml, DEFAULT_TUN_YAML)
            .unwrap_or_else(|e| die(&format!("创建 tun.yaml 失败: {e}")));
        return true;
    }

    let content = std::fs::read_to_string(&tun_yaml).unwrap_or_default();
    let mut lines: Vec<String> = content.lines().map(str::to_string).collect();
    let mut changed = false;

    if let Some(i) = lines.iter().position(|l| l.starts_with("ipv6:")) {
        if lines[i] != "ipv6: true" {
            lines[i] = "ipv6: true".to_string();
            changed = true;
        }
    } else {
        lines.insert(0, "ipv6: true".to_string());
        changed = true;
    }

    let managed = [
        ("tun:", None::<&str>),
        ("enable", Some("false")),
        ("auto-route", Some("true")),
        ("auto-detect-interface", Some("true")),
        ("inet6-address", Some("[fdfe:dcba:9877::1/126]")),
        ("dns-hijack", Some("[any:53]")),
    ];
    if let Some(t) = lines.iter().position(|l| l == "tun:") {
        let end = block_end(&lines, t);
        let indent = child_indent(&lines, t, end);
        let mut tun: Vec<String> = lines[t..end].to_vec();
        for (key, value) in managed.iter().skip(1) {
            if *key == "enable" {
                continue;
            }
            let Some(value) = value else { continue };
            let needle = format!("{key}:");
            if let Some(i) = tun
                .iter()
                .position(|l| l.trim_start().starts_with(&needle) && indent_of(l) == indent.len())
            {
                let want = format!("{indent}{key}: {value}");
                if tun[i] != want {
                    tun[i] = want;
                    changed = true;
                }
            } else {
                tun.push(format!("{indent}{key}: {value}"));
                changed = true;
            }
        }
        if !tun.iter().any(|l| l.trim_start().starts_with("enable:")) {
            tun.insert(1, format!("{indent}enable: false"));
            changed = true;
        }
        lines.splice(t..end, tun);
    } else {
        lines.push("tun:".to_string());
        for (key, value) in managed.iter().skip(1) {
            let Some(value) = value else { continue };
            lines.push(format!("  {key}: {value}"));
        }
        changed = true;
    }

    if changed {
        let out = format!("{}\n", lines.join("\n"));
        std::fs::write(&tun_yaml, out).unwrap_or_else(|e| die(&format!("更新 tun.yaml 失败: {e}")));
    }
    false
}

fn indent_of(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

fn block_end(lines: &[String], start: usize) -> usize {
    let mut end = start + 1;
    while end < lines.len() && (lines[end].starts_with(' ') || lines[end].trim().is_empty()) {
        end += 1;
    }
    end
}

fn child_indent(lines: &[String], start: usize, end: usize) -> String {
    lines[start + 1..end]
        .iter()
        .find(|l| !l.trim().is_empty())
        .map(|l| " ".repeat(indent_of(l)))
        .unwrap_or_else(|| "    ".to_string())
}

fn set_key(block: &mut Vec<String>, indent: &str, key: &str, value: &str) {
    let needle = format!("{key}:");
    if let Some(i) = block
        .iter()
        .position(|l| l.trim_start().starts_with(&needle) && indent_of(l) == indent.len())
    {
        block[i] = format!("{indent}{key}: {value}");
    } else {
        let pos = block
            .iter()
            .position(|l| l.trim_start().starts_with("enable:") && indent_of(l) == indent.len())
            .map(|i| i + 1)
            .unwrap_or(block.len());
        block.insert(pos, format!("{indent}{key}: {value}"));
    }
}

/// 注入 tun.yaml 到目标 config:
/// - 无 `tun:` → 剥掉旧顶层 `ipv6:` 后整段追加
/// - 已有 `tun:` → 同步顶层 `ipv6`, 并补齐 inet6-address / dns-hijack 等托管键
/// 两处都避免 YAML 顶层重复键 (重复键会让 mihomo 解析失败)。
pub fn inject_tun_at(conf: &str, conf_dir: &str) {
    let tun_yaml = format!("{conf_dir}/tun.yaml");
    if !std::path::Path::new(&tun_yaml).exists() {
        return;
    }
    let tun_content = std::fs::read_to_string(&tun_yaml).unwrap_or_default();
    let ipv6_line = tun_content
        .lines()
        .find(|l| l.starts_with("ipv6:"))
        .map(str::to_string);

    let content = std::fs::read_to_string(conf).unwrap_or_default();
    let mut lines: Vec<String> = content.lines().map(str::to_string).collect();

    if let Some(ref ipv6) = ipv6_line {
        if let Some(i) = lines.iter().position(|l| l.starts_with("ipv6:")) {
            lines[i] = ipv6.clone();
        }
    }

    match lines.iter().position(|l| l == "tun:") {
        None => {
            let ipv6 = ipv6_line
                .clone()
                .unwrap_or_else(|| "ipv6: true".to_string());
            let mut out: Vec<String> = lines
                .into_iter()
                .filter(|l| !l.starts_with("ipv6:"))
                .collect();
            out.push(ipv6);
            for l in tun_content.lines().filter(|l| !l.starts_with("ipv6:")) {
                out.push(l.to_string());
            }
            lines = out;
        }
        Some(t) => {
            let end = block_end(&lines, t);
            let indent = child_indent(&lines, t, end);
            let mut tun: Vec<String> = lines[t..end].to_vec();
            // 托管键: 以 tun.yaml 的值为准; enable 由 tun on/off 控制, 不覆盖
            for line in tun_content.lines() {
                let trimmed = line.trim_start();
                if !line.starts_with("  ") || trimmed.starts_with('#') || trimmed.is_empty() {
                    continue;
                }
                let Some((key, _)) = trimmed.split_once(':') else {
                    continue;
                };
                if key == "enable" {
                    continue;
                }
                let needle = format!("{}:", key);
                if let Some(i) = tun.iter().position(|l| {
                    l.trim_start().starts_with(&needle) && indent_of(l) == indent.len()
                }) {
                    tun[i] = format!("{indent}{trimmed}");
                } else {
                    tun.push(format!("{indent}{trimmed}"));
                }
            }
            lines.splice(t..end, tun);
        }
    }

    let out = format!("{}\n", lines.join("\n"));
    if out != content {
        std::fs::write(conf, out).unwrap_or_else(|e| die(&format!("注入 tun.yaml 失败: {e}")));
    }
}

/// 把 DNS 块改造成「CN/未知域名只解析 A, 代理域名走 fake-ip」。
/// 关键点: mihomo 的 `#disable-ipv6` 在本版本必须写成 `=true`,
/// 裸写会让整个上游查询失败 (A 也返回空)。
pub fn ensure_dns_overlay(conf: &str) {
    let content = std::fs::read_to_string(conf).unwrap_or_default();
    let mut lines: Vec<String> = content.lines().map(str::to_string).collect();

    let Some(start) = lines.iter().position(|l| l == "dns:") else {
        let pos = lines
            .iter()
            .position(|l| l == "proxies:" || l == "hosts:")
            .unwrap_or(0);
        let block: Vec<String> = DNS_BLOCK.lines().map(str::to_string).collect();
        lines.splice(pos..pos, block);
        let out = format!("{}\n", lines.join("\n"));
        std::fs::write(conf, out).unwrap_or_else(|e| die(&format!("注入 DNS 配置失败: {e}")));
        return;
    };

    let end = block_end(&lines, start);
    let indent = child_indent(&lines, start, end);
    let mut block: Vec<String> = lines[start..end].to_vec();

    set_key(&mut block, &indent, "enable", "true");
    set_key(&mut block, &indent, "enhanced-mode", "fake-ip");
    set_key(&mut block, &indent, "ipv6", "true");
    set_key(&mut block, &indent, "listen", "127.0.0.1:7874");
    if !block
        .iter()
        .any(|l| l.trim_start().starts_with("fake-ip-range:"))
    {
        set_key(&mut block, &indent, "fake-ip-range", "198.18.0.0/15");
    }
    if !block
        .iter()
        .any(|l| l.trim_start().starts_with("fake-ip-range6:"))
    {
        set_key(
            &mut block,
            &indent,
            "fake-ip-range6",
            "fdfe:dcba:9876::1/64",
        );
    }

    // 重写 fake-ip-filter: 代理域名 fake-ip, 其余 real-ip
    block.retain(|l| !l.trim_start().starts_with("fake-ip-filter-mode:"));
    let filter_pos = block
        .iter()
        .position(|l| l.trim_start().starts_with("fake-ip-filter:"));
    match filter_pos {
        Some(fi) => {
            let base = indent_of(&block[fi]);
            let mut j = fi + 1;
            while j < block.len() && (block[j].trim().is_empty() || indent_of(&block[j]) > base) {
                j += 1;
            }
            block.splice(
                fi + 1..j,
                [
                    format!("{indent}    - RULE-SET,proxy-domain,fake-ip"),
                    format!("{indent}    - MATCH,real-ip"),
                ],
            );
        }
        None => {
            let pos = block
                .iter()
                .position(|l| l.trim_start().starts_with("fake-ip-range6:"))
                .map(|i| i + 1)
                .unwrap_or(block.len());
            block.insert(pos, format!("{indent}fake-ip-filter:"));
            block.insert(
                pos + 1,
                format!("{indent}    - RULE-SET,proxy-domain,fake-ip"),
            );
            block.insert(pos + 2, format!("{indent}    - MATCH,real-ip"));
        }
    }
    let fpos = block
        .iter()
        .position(|l| l.trim_start().starts_with("fake-ip-filter:"))
        .unwrap_or(block.len());
    block.insert(fpos, format!("{indent}fake-ip-filter-mode: rule"));

    // nameserver: 统一为已知可用的国内 UDP DNS, 且必须带 #disable-ipv6=true
    // (裸写 #disable-ipv6 会让本版本的上游查询整体失败)
    let ns_servers = [
        "udp://223.5.5.5#disable-ipv6=true",
        "udp://119.29.29.29#disable-ipv6=true",
    ];
    if let Some(ns) = block.iter().position(|l| l.trim() == "nameserver:") {
        let base = indent_of(&block[ns]);
        let j = ns + 1;
        while j < block.len()
            && block[j].trim_start().starts_with("- ")
            && indent_of(&block[j]) > base
        {
            block.remove(j);
        }
        for (k, server) in ns_servers.iter().enumerate() {
            block.insert(ns + 1 + k, format!("{indent}    - '{server}'"));
        }
    } else {
        block.push(format!("{indent}nameserver:"));
        for server in ns_servers {
            block.push(format!("{indent}    - '{server}'"));
        }
    }

    // 代理节点域名解析: 不要指向 mihomo 自己 (会形成回环)
    if let Some(ps) = block
        .iter()
        .position(|l| l.trim() == "proxy-server-nameserver:")
    {
        let base = indent_of(&block[ps]);
        let j = ps + 1;
        while j < block.len()
            && block[j].trim_start().starts_with("- ")
            && indent_of(&block[j]) > base
        {
            block.remove(j);
        }
        block.insert(ps + 1, format!("{indent}    - udp://223.5.5.5"));
    } else {
        block.push(format!("{indent}proxy-server-nameserver:"));
        block.push(format!("{indent}    - udp://223.5.5.5"));
    }

    // 删除旧的 nameserver-policy, 统一由 fake-ip 规则控制
    if let Some(np) = block.iter().position(|l| l.trim() == "nameserver-policy:") {
        let base = indent_of(&block[np]);
        let mut j = np + 1;
        while j < block.len() && (block[j].trim().is_empty() || indent_of(&block[j]) > base) {
            j += 1;
        }
        block.drain(np..j);
    }

    lines.splice(start..end, block);
    let out = format!("{}\n", lines.join("\n"));
    if out != content {
        std::fs::write(conf, out).unwrap_or_else(|e| die(&format!("注入 DNS 配置失败: {e}")));
    }
}

/// 确保 rule-providers 里有 proxy-domain (供 fake-ip-filter 与订阅路由使用)。
pub fn ensure_rule_provider(conf: &str) {
    let content = std::fs::read_to_string(conf).unwrap_or_default();
    let missing: Vec<_> = PROVIDERS
        .iter()
        .filter(|p| !content.lines().any(|l| l.trim() == format!("{}:", p.0)))
        .collect();
    if missing.is_empty() {
        return;
    }

    let mut lines: Vec<String> = content.lines().map(str::to_string).collect();
    if let Some(rp) = lines.iter().position(|l| l == "rule-providers:") {
        let end = block_end(&lines, rp);
        let indent = child_indent(&lines, rp, end);
        let child = format!("{indent}    ");
        let mut block = Vec::new();
        for p in missing {
            let (name, behavior, format, url, path) = *p;
            block.push(format!("{indent}{name}:"));
            block.push(format!("{child}type: http"));
            block.push(format!("{child}behavior: {behavior}"));
            block.push(format!("{child}format: {format}"));
            block.push(format!("{child}url: {url}"));
            block.push(format!("{child}path: ./ruleset/{path}"));
            block.push(format!("{child}interval: 86400"));
        }
        lines.splice(end..end, block);
    } else {
        let pos = lines.iter().position(|l| l == "proxies:").unwrap_or(0);
        let block: Vec<String> = PROVIDER_BLOCK.lines().map(str::to_string).collect();
        lines.splice(pos..pos, block);
    }

    let out = format!("{}\n", lines.join("\n"));
    std::fs::write(conf, out).unwrap_or_else(|e| die(&format!("注入 rule-providers 失败: {e}")));
}

/// 在 GEOIP,CN 之前插入 CN IPv4/IPv6 规则集:
/// GeoIP 库对 CDN/新分配段和 IPv6 的覆盖有限, 用 APNIC 衍生的 CN 段列表兜底,
/// 减少「海外 IP 被误判成 CN → 直连」的情况。
pub fn ensure_cn_ip_rules(conf: &str) {
    let content = std::fs::read_to_string(conf).unwrap_or_default();
    let missing: Vec<&str> = ["cn-ip4", "cn-ip6"]
        .iter()
        .copied()
        .filter(|name| !content.lines().any(|l| l.contains(&format!("RULE-SET,{name},"))))
        .collect();
    if missing.is_empty() {
        return;
    }

    let mut lines: Vec<String> = content.lines().map(str::to_string).collect();
    let anchor = lines
        .iter()
        .position(|l| l.trim() == "- GEOIP,CN,DIRECT")
        .or_else(|| lines.iter().position(|l| l.trim().starts_with("- MATCH,")));
    let Some(i) = anchor else { return };
    let indent = " ".repeat(indent_of(&lines[i]));
    let ins: Vec<String> = missing
        .iter()
        .map(|name| format!("{indent}- RULE-SET,{name},DIRECT"))
        .collect();
    lines.splice(i..i, ins);

    let out = format!("{}\n", lines.join("\n"));
    std::fs::write(conf, out).unwrap_or_else(|e| die(&format!("注入 CN IP 规则失败: {e}")));
}

/// 统一入口: 订阅 update / sub use / tun on 时调用。返回是否新建 tun.yaml。
pub fn apply(conf: &str, conf_dir: &str) -> bool {
    let created = ensure_tun_yaml(conf_dir);
    inject_tun_at(conf, conf_dir);
    ensure_dns_overlay(conf);
    ensure_rule_provider(conf);
    ensure_cn_ip_rules(conf);
    created
}
#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("cone-test-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const OLD_CONFIG: &str = r#"external-controller: 127.0.0.1:9090
dns:
    default-nameserver:
        - 223.5.5.5
    enable: true
    enhanced-mode: fake-ip
    fake-ip-filter:
        - +.bnsepserv.com
    fake-ip-range: 198.18.0.0/15
    ipv6: false
    listen: 127.0.0.1:7874
    nameserver:
        - tls://119.29.29.29
        - https://dns.pub/dns-query
    proxy-server-nameserver:
        - udp://127.0.0.1:7874
    use-hosts: true
proxies: []
"#;

    #[test]
    fn dns_overlay_rewrites_old_config_idempotently() {
        let dir = temp_dir("dns");
        let p = dir.join("config.yaml");
        std::fs::write(&p, OLD_CONFIG).unwrap();
        let path = p.to_str().unwrap();

        ensure_dns_overlay(path);
        let once = std::fs::read_to_string(&p).unwrap();
        assert!(once.contains("    ipv6: true"), "{once}");
        assert!(once.contains("enhanced-mode: fake-ip"));
        assert!(once.contains("fake-ip-filter-mode: rule"));
        assert!(once.contains("- RULE-SET,proxy-domain,fake-ip"));
        assert!(once.contains("- MATCH,real-ip"));
        assert!(
            once.contains("'udp://223.5.5.5#disable-ipv6=true'"),
            "{once}"
        );
        assert!(once.contains("'udp://119.29.29.29#disable-ipv6=true'"));
        assert!(!once.contains("tls://119.29.29.29"));
        assert!(once.contains("- udp://223.5.5.5"));
        assert!(once.contains("fake-ip-range6:"));
        assert!(!once.contains("+.bnsepserv.com"));
        assert!(!once.contains("udp://127.0.0.1:7874"));

        ensure_dns_overlay(path);
        let twice = std::fs::read_to_string(&p).unwrap();
        assert_eq!(once, twice, "overlay must be idempotent");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rule_provider_is_added_once() {
        let dir = temp_dir("provider");
        let p = dir.join("config.yaml");
        std::fs::write(&p, "proxies: []\n").unwrap();
        let path = p.to_str().unwrap();

        ensure_rule_provider(path);
        let once = std::fs::read_to_string(&p).unwrap();
        assert!(once.contains("rule-providers:"));
        assert!(once.contains("proxy-domain:"));
        assert!(once.contains("behavior: domain"));
        assert!(once.contains("cn-ip4:"));
        assert!(once.contains("cn-ip6:"));
        assert!(once.contains("behavior: ipcidr"));

        ensure_rule_provider(path);
        let twice = std::fs::read_to_string(&p).unwrap();
        assert_eq!(once, twice);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cn_ip_rules_are_inserted_before_geoip_once() {
        let dir = temp_dir("cnrules");
        let p = dir.join("config.yaml");
        std::fs::write(
            &p,
            "rules:\n    - GEOIP,CN,DIRECT\n    - MATCH,Bitz Net\n",
        )
        .unwrap();
        let path = p.to_str().unwrap();

        ensure_cn_ip_rules(path);
        let once = std::fs::read_to_string(&p).unwrap();
        assert!(
            once.contains(
                "    - RULE-SET,cn-ip4,DIRECT\n    - RULE-SET,cn-ip6,DIRECT\n    - GEOIP,CN,DIRECT"
            ),
            "{once}"
        );

        ensure_cn_ip_rules(path);
        let twice = std::fs::read_to_string(&p).unwrap();
        assert_eq!(once, twice);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tun_yaml_migrates_without_touching_enable() {
        let dir = temp_dir("tun");
        let p = dir.join("tun.yaml");
        std::fs::write(
            &p,
            "ipv6: false\ntun:\n  enable: true\n  auto-route: true\n  auto-detect-interface: true\n",
        )
        .unwrap();

        assert!(!ensure_tun_yaml(dir.to_str().unwrap()));
        let s = std::fs::read_to_string(&p).unwrap();
        assert!(s.contains("ipv6: true"));
        assert!(s.contains("enable: true"));
        assert!(s.contains("inet6-address: [fdfe:dcba:9877::1/126]"));
        assert!(s.contains("dns-hijack: [any:53]"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
