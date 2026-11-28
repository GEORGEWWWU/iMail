<div align="center">

<img src="assets/imail-icon-256.png" width="96" height="96" alt="iMail Logo" />

# iMail

**轻盈、纯净、一站通吃的原生 Rust 桌面邮箱**

零 WebView · 零 Electron · 单文件 `iMail.exe` · 约 64 MB 内存常驻

[![Platform](https://img.shields.io/badge/Windows-10%20%2F%2011%20x64-18181B?style=flat-square)](https://github.com/GEORGEWWWU/iMail)
[![Rust](https://img.shields.io/badge/Rust-Native%20GPUI-168A5B?style=flat-square)](https://github.com/GEORGEWWWU/iMail)
[![License](https://img.shields.io/badge/License-MIT-52525B?style=flat-square)](LICENSE)

</div>

---

## 界面一览

<table>
  <tr>
    <td><img src="screenshots/01-light-1280x820-inbox.png" alt="浅色界面" /></td>
    <td><img src="screenshots/02-dark-1280x820-inbox.png" alt="深色界面" /></td>
  </tr>
  <tr>
    <td align="center"><sub>淡白浅色 · 零线条平面层级</sub></td>
    <td align="center"><sub>纯黑深色 · 跟随系统自动切换</sub></td>
  </tr>
  <tr>
    <td><img src="screenshots/03-light-1024x768-settings.png" alt="设置页" /></td>
    <td><img src="screenshots/04-light-900x620-add-account.png" alt="连接邮箱" /></td>
  </tr>
  <tr>
    <td align="center"><sub>系统自启、托盘常驻与独立持久化存储</sub></td>
    <td align="center"><sub>预置邮箱后缀 + 各平台授权页一键直达</sub></td>
  </tr>
</table>

---

## 为什么做 iMail？

很多桌面邮箱客户端动辄内置整套浏览器内核，内存占用几百 MB，界面堆满线条和冗余功能。  
**iMail** 只想做好一件事——把你的 QQ / Foxmail、Gmail、Outlook、163 / 126、iCloud 和企业邮箱干净地收进一个极轻的原生窗口里。

- **单文件便携**：全部图标、SQLite FTS5 引擎与 TLS 根证书静态打进一个 `iMail.exe`，带走就能跑。
- **数据永不丢失**：邮件索引、配置与加密凭据仓独立存放在非 C 盘根目录的 `iMailData\`，升级、降级或删除程序都不会丢数据，也不占 C 盘空间。
- **纯净平面美学**：自绘沉浸式无边框标题栏，全界面零分割线，淡白与纯黑两套主题默认跟随系统自动切换，搭配丝滑阻尼滚动与叠化侧栏动画。
- **省心接邮箱**：选好邮箱自动预置后缀（只填账号前缀即可），并内置各平台官网开启 IMAP / 获取授权码的直达入口。
- **隐私优先**：无内嵌浏览器，剥离邮件脚本，默认拦截远程追踪图片，凭据写入 Windows 凭据管理器 / DPAPI 加密保管。
- **后台安静常驻**：关闭窗口自动收进右下角系统托盘继续同步，支持设置 Windows 开机自启。

---

## 快速上手

1. 下载或构建 `iMail.exe`，放到任意非 C 盘位置双击运行。
2. 点击 **连接邮箱账号**，选择你的邮箱服务商：
   - **QQ / Foxmail**：点击内置入口去 QQ 邮箱网页版开启 IMAP，填入 16 位授权码即可。
   - **Gmail / Outlook**：支持系统浏览器 OAuth 2.0 授权或应用专用密码。
   - **163 / 126 / iCloud / 企业邮箱**：选择对应模板或自定义 IMAPS 993 服务器。
3. 常用小细节：
   - 再次点击列表里正在阅读的邮件，可直接收起阅读面板。
   - 列表往下滑后，右下角会出现回顶部小三角，一点即滑回顶部。
   - 点右上角关闭键会隐藏到系统托盘后台常驻，右键托盘图标选「退出 iMail」即可完全退出。

---

## 从源码构建

需要 Windows 10/11 x64、Rust stable 与 MSVC Build Tools：

```powershell
# 测试与构建 Release 单文件可执行程序
cargo test --workspace
cargo build --release
```

---

<div align="center">
  <sub>MIT License · Made with Rust & GPUI</sub>
</div>
