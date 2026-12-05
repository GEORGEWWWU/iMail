<div align="center">

<img src="assets/imail-icon-256.png" width="96" height="96" alt="iMail Logo" />

# iMail

**轻盈、纯净、一站通吃的原生 Rust 桌面邮箱**

零 WebView · 零 Electron · 单文件 `iMail-Windows-amd64.exe` · 约 64 MB 内存常驻

[![Version](https://img.shields.io/badge/Release-v1.0.4-168A5B?style=flat-square)](https://github.com/GEORGEWWWU/iMail/releases/tag/v1.0.4)
[![Platform](https://img.shields.io/badge/Windows-amd64-18181B?style=flat-square)](https://github.com/GEORGEWWWU/iMail/releases)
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

- **单文件便携**：全部图标、SQLite FTS5 引擎与 TLS 根证书静态打进单个 `iMail-Windows-amd64.exe`，带走就能跑。
- **自动收信与新邮件通知**：IMAP 邮箱支持 IDLE 长连接及轮询兜底，Outlook 通过 Microsoft Graph 同步收件箱。新邮件可通过 Windows 系统通知和独立的桌面卡片打开，支持切换提示音、调整音量与预览桌面卡片。
- **数据永不丢失**：邮件索引、配置与加密凭据仓独立存放在非 C 盘根目录的 `iMailData\`，升级、降级或删除程序都不会丢数据，也不占 C 盘空间。
- **纯净平面美学与丝滑阅读**：自绘沉浸式无边框标题栏、零分割线淡白/纯黑自动主题、阻尼平滑滚动。富文本阅读器支持行内粗体、链接和标题排版，以及拖拽框选、`Ctrl+C` 复制与右键菜单。
- **省心接邮箱**：Outlook 支持微软账户一键登录，网易 163 / 126 按邮箱后缀自动配置 IMAP。需要客户端授权码的邮箱可通过内置入口打开官方指引。
- **隐私优先**：无内嵌浏览器，剥离邮件脚本。阅读器支持按邮件关闭远程图片加载，凭据由 Windows 凭据管理器或 DPAPI 加密保管。
- **后台安静常驻**：关闭窗口自动收进右下角系统托盘继续实时收信，支持设置 Windows 开机自启。

---

## 快速上手

1. 下载 [Windows x64 便携版](https://github.com/GEORGEWWWU/iMail/releases/latest/download/iMail-Windows-amd64.exe) 或 [Android APK](https://github.com/GEORGEWWWU/iMail/releases/latest/download/iMail-Android-universal.apk)。[版本说明与 SHA-256 校验文件](https://github.com/GEORGEWWWU/iMail/releases/tag/v1.0.4)
2. 点击 **连接邮箱账号**，选择你的邮箱服务商：
   - **QQ / Foxmail**：点击内置入口去 QQ 邮箱网页版开启 IMAP，填入 16 位授权码即可。
   - **Gmail**：使用 Google 应用专用密码，或填写自建 Google Cloud 桌面客户端凭据后进行 OAuth 2.0 授权。
   - **Outlook**：点击「使用 Microsoft 账户登录」，在系统浏览器完成授权即可同步收件箱。
   - **163 / 126 / yeah.net**：在网易邮箱开启 IMAP 并生成客户端授权码，将地址和授权码填入 iMail。同一地址可重新连接以更新授权码。
   - **中国移动 139 邮箱**：选择「通用 IMAP / 企业邮箱」，填写完整的 `手机号@139.com`、`imap.139.com` 和端口 `993`。在 139 邮箱网页端开启 IMAP 后，使用[客户端授权码](https://help.mail.10086.cn/statichtml/22/Content/1234606.html)连接。
   - **iCloud / 企业邮箱**：iCloud 使用 Apple App 专用密码。企业邮箱按服务商提供的 IMAP 服务器和凭据配置。
3. 常用小细节：
   - 阅读区支持自由拖拽框选正文/主题/发件人、`Ctrl+C` 复制、顶栏一键复制与右键菜单。
   - 右键侧边栏邮箱可复制完整地址。选中邮箱筛选邮件后，也可点击列表顶部的邮箱地址复制。
   - 再次点击列表里正在阅读的邮件，可直接收起阅读面板；列表下滑后右下角会出现回顶部按钮。
   - 点右上角关闭键会隐藏到系统托盘后台常驻，右键托盘图标可快速打开、同步或退出。

---

## 安卓版

**iMail for Android** 是一款以 Rust 核心驱动、极致轻量且零广告的极简多账号邮件客户端，支持实时收信、正文秒开与链接安全审查，**基于 Android 16（API 36）开发，最低兼容 Android 6.0（API 23）**。

![iMail for Android](screenshots/android-showcase-16x9.png)

`dist/iMail-Android-universal.apk` 包含 arm64-v8a 和 armeabi-v7a 双架构，使用与桌面版一致的平面美学及 Android Keystore 凭据加密，邮件同步、FTS5 搜索与安全阅读全面复用 Rust 核心。Gmail 使用应用专用密码，Outlook 支持应用内授权页一键完成 Microsoft 登录。

需要 JDK 17、Android SDK 36、Build Tools 36.0.0、NDK r27c 和 Rust Android 目标。首次配置 Rust 目标时运行以下命令。

```powershell
rustup target add aarch64-linux-android armv7-linux-androideabi
```

签名密钥由构建脚本保存在 Cargo 工具目录。发布覆盖更新时继续使用同一密钥，或通过 `-Keystore` 和 `IMAIL_ANDROID_KEYSTORE_PASSWORD` 指定已有签名。

---
## 从源码构建

需要 Windows 10/11 x64、Rust stable、MSVC Build Tools 和上述 Android 工具链。每次交付使用统一脚本，同时生成 Windows EXE、Android APK 和校验文件。

139 邮箱兼容连接使用随程序静态链接的 OpenSSL。编译 Windows 版需要原生 Windows Perl（如 Strawberry Perl），编译 Android 版需要兼容 POSIX 的 Perl、GNU Make 和 shell（如 MSYS2）。统一构建时可将 MSYS2 的工具目录加入 PATH，并通过 `OPENSSL_SRC_PERL` 指定 Windows Perl；Android 脚本使用 PATH 中的 Perl，也可通过 `IMAIL_ANDROID_OPENSSL_PERL` 指定。

```powershell
pwsh -File scripts/build-dist.ps1
```

---

<div align="center">
  <sub>MIT License · Made with Rust & GPUI</sub>
</div>
