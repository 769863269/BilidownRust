//! 面向用户的错误分类（P1-8）。
//!
//! 把底层 anyhow / reqwest / B 站 API 的原始错误文本归类成「类别 + 建议」，
//! 同时保留原始详情（`详情：...`）便于排障与日志对照。纯函数且幂等：
//! 对已分类的文案再次调用会原样返回；取消/暂停这类控制流错误不改写。

const DETAIL_PREFIX: &str = "【";

fn wrap(title: &str, advice: &str, raw: &str) -> String {
    format!("{DETAIL_PREFIX}{title}】{advice}（详情：{raw}）")
}

/// 把原始错误文本分类成给终端用户看的可行动文案。
pub fn classify(raw: &str) -> String {
    let raw = raw.trim();
    if raw.is_empty() {
        return String::new();
    }
    // 幂等：已经是分类后的文案
    if raw.starts_with(DETAIL_PREFIX) && raw.contains("（详情：") {
        return raw.to_string();
    }
    // 取消/暂停不是错误，保持原样（任务队列会把它们转成 Paused）
    if raw.contains("下载已取消") || raw.contains("已暂停") {
        return raw.to_string();
    }
    let lower = raw.to_lowercase();

    // 1. 缺少 FFmpeg（要先于「ffmpeg 处理失败」判断）
    if raw.contains("未找到 ffmpeg")
        || raw.contains("找不到 ffmpeg")
        || raw.contains("ffmpeg 路径不存在")
    {
        return wrap(
            "缺少 FFmpeg",
            "混流/转码需要 FFmpeg。建议：把 ffmpeg.exe 放到程序目录或系统 PATH，或在「设置 → FFmpeg 路径」填写路径（环境变量 BILIDOWN_FFMPEG 亦可）",
            raw,
        );
    }
    // 2. FFmpeg 执行失败
    if lower.contains("ffmpeg") {
        return wrap(
            "FFmpeg 处理失败",
            "混流或音频提取失败，音视频文件可能不完整。建议：保留的 .m4s 分片可在「工具」页手动混流；仍失败请查看日志并更新/更换 FFmpeg",
            raw,
        );
    }
    // 3. B 站风控
    if raw.contains("code=-352")
        || raw.contains("code=-412")
        || raw.contains("HTTP 412")
        || raw.contains("风控")
    {
        return wrap(
            "B 站风控拦截",
            "请求被 B 站安全校验拦截（code -352 / HTTP 412）。建议：先在浏览器确认能正常登录和播放；稍后重试，并降低「设置 → 分片并发数」与同时下载任务数",
            raw,
        );
    }
    // 4. 登录 / 权限 / 大会员
    if raw.contains("code=-101")
        || raw.contains("code=-403")
        || raw.contains("未登录")
        || raw.contains("需要登录")
        || raw.contains("权限不足")
        || raw.contains("大会员")
    {
        return wrap(
            "登录或权限不足",
            "该内容需要登录 / 大会员或相应权限。建议：在「账号」页扫码登录有权限的账号后重试；若刚登录请等待会员状态刷新",
            raw,
        );
    }
    // 5. 视频不存在 / 不可见
    if raw.contains("code=-404")
        || raw.contains("code=62002")
        || raw.contains("code=62004")
        || raw.contains("稿件不可见")
        || raw.contains("视频不存在")
        || raw.contains("已删除")
    {
        return wrap(
            "视频不可用",
            "稿件不存在、已删除或当前地区不可见。建议：在浏览器确认视频仍可访问，并检查 BV/av 号是否正确",
            raw,
        );
    }
    // 6. 画质 / 编码筛选后无可用流
    if raw.contains("没有可用的视频流")
        || raw.contains("没有可用的流地址")
        || raw.contains("没有可用的音频流")
    {
        return wrap(
            "无可用清晰度或编码",
            "当前视频没有满足筛选条件的清晰度 / 编码（高画质可能需要大会员）。建议：降低首选画质、切换编码偏好或先登录有权限的账号",
            raw,
        );
    }
    // 7. CDN / 分片源异常（HTTP 状态码类）
    if raw.contains("HTTP 403")
        || raw.contains("HTTP 404")
        || raw.contains("HTTP 5")
        || raw.contains("探测失败")
        || raw.contains("所有候选源都不可用")
        || raw.contains("期望 HTTP 206")
        || raw.contains("无法确定文件大小")
    {
        return wrap(
            "视频 CDN 异常",
            "视频 CDN 返回异常状态（403/404/5xx 或无法探测大小），链接可能已过期或节点被限流。建议：稍后重试（已下载分片会保留续传）；若使用代理请确认能访问 B 站视频域名",
            raw,
        );
    }
    // 8. 网络
    if raw.contains("HTTP 请求失败")
        || lower.contains("error sending request")
        || lower.contains("timed out")
        || lower.contains("timeout")
        || lower.contains("dns")
        || lower.contains("connection")
        || lower.contains("reqwest")
        || raw.contains("超时")
        || raw.contains("连接")
        || raw.contains("单连接下载失败")
        || raw.contains("单连接下载未完成")
    {
        return wrap(
            "网络连接异常",
            "请求 B 站或视频 CDN 失败或超时。建议：检查网络与代理设置；稍后重试（分片会保留续传）",
            raw,
        );
    }
    // 9. 磁盘空间
    if lower.contains("os error 112")
        || lower.contains("not enough space")
        || lower.contains("no space left")
        || raw.contains("磁盘空间不足")
    {
        return wrap(
            "磁盘空间不足",
            "输出磁盘已满。建议：清理磁盘或更改「保存位置」后重试（分片会保留续传）",
            raw,
        );
    }
    // 10. 文件被占用 / 无权限
    if lower.contains("os error 5")
        || lower.contains("os error 32")
        || lower.contains("os error 33")
        || lower.contains("access denied")
        || lower.contains("being used by another process")
        || raw.contains("拒绝访问")
        || raw.contains("正由另一进程使用")
    {
        return wrap(
            "文件被占用或无写入权限",
            "无法写入目标文件。建议：关闭占用该文件的播放器/程序，检查保存目录是否有写入权限，或更改「保存位置」后重试",
            raw,
        );
    }
    // 11. 输入无法识别
    if raw.contains("未找到 BV 号")
        || raw.contains("无法识别")
        || raw.contains("无法解析")
        || raw.contains("未找到视频")
    {
        return wrap(
            "输入无法识别",
            "无法从输入中解析出视频。建议：粘贴 BV 号、av 号或完整的视频链接（支持 b23.tv 短链、bilibili.com/video/... 与 av 链接）",
            raw,
        );
    }
    // 兜底
    wrap(
        "操作失败",
        "请查看日志文件（「设置 → 打开日志目录」）了解详情后重试",
        raw,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffmpeg_missing() {
        let s = classify("未找到 ffmpeg。可任选一种方式：");
        assert!(s.starts_with("【缺少 FFmpeg】"), "{s}");
    }

    #[test]
    fn ffmpeg_exec_failure() {
        let s = classify("ffmpeg 混流失败: exit status 1");
        assert!(s.starts_with("【FFmpeg 处理失败】"), "{s}");
    }

    #[test]
    fn risk_control() {
        let s = classify("API 返回错误 code=-352: 风控校验失败");
        assert!(s.starts_with("【B 站风控拦截】"), "{s}");
    }

    #[test]
    fn auth_required() {
        let s = classify("API 返回错误 code=-101: 账号未登录");
        assert!(s.starts_with("【登录或权限不足】"), "{s}");
    }

    #[test]
    fn video_not_found() {
        let s = classify("API 返回错误 code=-404: 啥都木有");
        assert!(s.starts_with("【视频不可用】"), "{s}");
    }

    #[test]
    fn network_error() {
        let s = classify("HTTP 请求失败: error sending request for url (https://api.bilibili.com/x/web-interface/view)");
        assert!(s.starts_with("【网络连接异常】"), "{s}");
    }

    #[test]
    fn cdn_error() {
        let s = classify("所有候选源都不可用");
        assert!(s.starts_with("【视频 CDN 异常】"), "{s}");
    }

    #[test]
    fn disk_full() {
        let s = classify("写入失败（D:\\a.bin）: 磁盘空间不足 (os error 112)");
        assert!(s.starts_with("【磁盘空间不足】"), "{s}");
    }

    #[test]
    fn permission_denied() {
        let s = classify("写入失败（D:\\a.bin）: 拒绝访问。 (os error 5)");
        assert!(s.starts_with("【文件被占用或无写入权限】"), "{s}");
    }

    #[test]
    fn invalid_input() {
        let s = classify("未找到 BV 号（支持 BV 号 / av 号 / 链接 / 短链）");
        assert!(s.starts_with("【输入无法识别】"), "{s}");
    }

    #[test]
    fn cancel_is_untouched() {
        let raw = "下载已取消（分片保留，可续传）";
        assert_eq!(classify(raw), raw);
    }

    #[test]
    fn idempotent() {
        let once = classify("HTTP 请求失败: operation timed out");
        assert_eq!(classify(&once), once);
    }

    #[test]
    fn fallback_keeps_detail() {
        let raw = "something totally unexpected";
        let s = classify(raw);
        assert!(s.contains(raw) && s.starts_with("【操作失败】"), "{s}");
    }
}
