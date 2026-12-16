# WBI 签名（重制成败的关键）

原版 Bilidown 停更的第一死因就是**完全没有实现 WBI 签名**：源码中零个 `w_rid` / `wts` / MD5，
调用 `x/player/playurl` 时是裸参数。B 站自 2023 年起对该接口强制 WBI 签名，未签名请求会被拒。

## 算法（与官方前端 / 社区参考实现一致）

1. `GET https://api.bilibili.com/x/web-interface/nav`
   → `data.wbi_img.img_url` 与 `data.wbi_img.sub_url`
2. 取 URL 路径最后一段、去扩展名，得 `img_key` / `sub_key`（各 32 位十六进制）
3. `raw = img_key + sub_key`（64 字符）
4. 按固定 64 位重排表 `MIXIN_KEY_ENC_TAB` 取前 32 位 → `mixin_key`
5. 业务参数：值中过滤掉 `!'()*` 五个字符，附 `wts = 秒级时间戳`，按 key 字典序排序
6. query = URL 编码后的 `k=v` 用 `&` 连接
7. `w_rid = md5(query + mixin_key)`，附到 query 末尾

## 固定测试向量（单元测试逐字节校验）

- img_key = `7cd084941338484aae1ad9425b84077c`
- sub_key = `4932caff0ff746eab6f01bf08b70ac45`
- mixin_key = `ea1db124af3c7062474693fa704f4ff8`
- params = `{foo:114, bar:514, baz:1919810}`，wts = `1702204169`
- query = `bar=514&baz=1919810&foo=114&wts=1702204169`
- **w_rid = `6149fdadf571698ca7e6a567265cd0ee`**

任何一步（重排表顺序、过滤字符集、编码规则、拼接顺序）出错都会导致签名失效，
因此这些向量是回归测试的第一道防线。

## 注意事项

- `wts` 时间戳需要与服务器时间偏差不要太大（一般几分钟内可接受）
- 每次 nav 返回的 key 会变（按会话/时段），客户端需缓存并适时刷新
- playurl 必须携带 Cookie（登录态决定可用画质），未登录最高 360P/480P
- 重排表必须与官方一致，禁止"优化"字符拼接顺序
