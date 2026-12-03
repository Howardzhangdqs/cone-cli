// TUN 设置管理: tun.yaml 生成与注入
//
// tun.yaml 是顶层共享的 TUN 全局设置, 在订阅 update / sub use / tun on 时
// 注入到各订阅 config.yaml (幂等)。核心是顶层 `ipv6: false`:
// mihomo 读到后会清空 tun.inet6-address (parseIPV6), 即 TUN 不再接管 IPv6。
//
// 背景: 家宽常见「网卡有 ULA IPv6 (运营商 NAT66) 但到部分 v6 目标不通」。
// TUN 模式下 mihomo 在本地代答 TCP 握手, App 误以为 v6 可用而放弃 v4 回退,
// 导致微信公众号 (WeChatAppEx) 等页面反复超时打不开。

use crate::cmds::die;

/// 默认 tun.yaml 模板。tun: 段第一行必须是 enable —— cone-cli tun on/off
/// 按行翻转紧邻 `tun:` 下一行的 enable 值 (见 cmds::flip_tun_in_config)。
const DEFAULT_TUN_YAML: &str = r#"# cone-cli TUN 全局设置 (顶层共享; 订阅 update / sub use / tun on 时自动注入各订阅 config.yaml)
#
# ipv6: false —— 关键: mihomo 读到顶层 ipv6:false 会清空 TUN 的 IPv6 接管
#   (tun.inet6-address 置空)。否则在「网卡有 ULA v6 但实际到部分 v6 目标不通」的
#   家宽环境 (运营商 NAT66), TUN 本地代答 TCP 握手会让微信等 App 误以为 v6 可用、
#   放弃 IPv4 回退, 公众号等页面反复超时。如网络 v6 完整且需 TUN 接管, 改回 true。
ipv6: false
tun:
  enable: false
  auto-route: true
  auto-detect-interface: true
"#;

/// tun.yaml 不存在时用默认模板创建。返回是否新建。
pub fn ensure_tun_yaml(conf_dir: &str) -> bool {
    let tun_yaml = format!("{conf_dir}/tun.yaml");
    if std::path::Path::new(&tun_yaml).exists() {
        return false;
    }
    std::fs::write(&tun_yaml, DEFAULT_TUN_YAML)
        .unwrap_or_else(|e| die(&format!("创建 tun.yaml 失败: {e}")));
    true
}

/// 注入 tun.yaml 到目标 config:
/// - config 无 ^tun: 段 → 剥掉已有顶层 ^ipv6: 行后整段追加
/// - config 已有 ^tun: 段 → 视为用户手工维护, 只同步顶层 ^ipv6: 行
/// 两处都避免 YAML 顶层重复键 (重复键会让 mihomo 解析失败)。
pub fn inject_tun_at(conf: &str, conf_dir: &str) {
    let tun_yaml = format!("{conf_dir}/tun.yaml");
    if !std::path::Path::new(&tun_yaml).exists() {
        return;
    }
    let tun_content = std::fs::read_to_string(&tun_yaml).unwrap_or_default();
    let ipv6_line = tun_content.lines().find(|l| l.starts_with("ipv6:"));

    let content = std::fs::read_to_string(conf).unwrap_or_default();
    let has_tun = content.lines().any(|l| l.starts_with("tun:"));

    let mut out = String::with_capacity(content.len() + tun_content.len() + 64);
    if !has_tun {
        for line in content.lines() {
            if ipv6_line.is_some() && line.starts_with("ipv6:") {
                continue; // 剥掉旧值, 由 tun.yaml 统一提供
            }
            out.push_str(line);
            out.push('\n');
        }
        out.push_str(&tun_content);
    } else if let Some(ipv6) = ipv6_line {
        let mut synced = false;
        for line in content.lines() {
            if line.starts_with("ipv6:") {
                out.push_str(ipv6); // 原位替换
                out.push('\n');
                synced = true;
            } else {
                if !synced && line.starts_with("tun:") {
                    out.push_str(ipv6); // 插在 tun: 段之前
                    out.push('\n');
                    synced = true;
                }
                out.push_str(line);
                out.push('\n');
            }
        }
        if !out.ends_with('\n') {
            out.push('\n');
        }
        if out == content {
            return; // 已同步, 避免无谓写盘
        }
    } else {
        return; // tun.yaml 未声明顶层 ipv6, 无需同步
    }
    if !out.ends_with('\n') {
        out.push('\n');
    }
    std::fs::write(conf, out).unwrap_or_else(|e| die(&format!("注入 tun.yaml 失败: {e}")));
}
