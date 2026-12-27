# VoicePet 语音桌宠 · Rust 版

双击本地的 `dist/VoicePet.exe` 打开启动台。Windows x64 单文件程序，图片和图标已嵌入。日常使用无需 Python、Qt 或 Rust 开发环境。

本仓库只管理 Rust 项目。当前为第四版 `v4`（程序版本 `0.6.0`），加入桌宠待机动作与鼠标互动。`v3`（`0.5.0`）保留桌宠状态和识别气泡改版。`v2`（`0.4.0`）保留启动台和设置页改版，`v1`（`0.3.1`）保留美化前的第一版。各版截图、已完成的功能和未验证的部分见[版本记录](CHANGELOG.md)。仓库不包含 `dist/`，从源码获取项目后可按下方的[重建步骤](#实现与重建)生成程序。

![启动台](docs/launcher.png)

## 使用

1. 打开设置，粘贴 DeepSeek API Key。输入框右侧的眼睛图标可显示或隐藏本次输入。可先点“测试连接”，通过后点“保存设置”。输入框留空时沿用原配置。当前 Windows 用户的 VoicePet 凭据优先于环境变量 `DEEPSEEK_API_KEY`。
2. 点击“唤醒桌宠”。单击角色开始录音，再单击结束。最长 118 秒。录音会在停止后发送给 DeepSeek 识别，服务可能产生费用。
3. 识别气泡会随文字增减调整高度，最多同时显示七行，长文可滚动查看。点“复制”成功后会显示绿色对勾，再次编辑后需重新复制。在桌宠或气泡上按 Esc 可关闭气泡。拖动桌宠可保存位置，右键菜单可打开启动台、收起或退出。
4. 录音或识别时，打开启动台、收起或退出会取消当前任务。已经发出的数据无法撤回，取消后不会交付迟到的结果。再次启动程序会找回窗口，忙碌时不会中断正在执行的任务。

![桌宠待机、悬停和拖动演示](docs/pet-motion.gif)

桌宠待机时会轻轻起伏、偶尔眨眼。鼠标移到角色上时，它会稍微抬头，身旁亮起星光。向左右拖动时角色会倾斜，松手后回正。状态文字始终保持水平。

桌宠每次唤醒时都会读取 Windows 动画设置。关闭系统动画效果后，重新唤醒桌宠即可停用上述动作，录音计时和识别状态仍会照常更新。

![桌宠状态](docs/pet-states.png)

录音时的动条用于提示录音状态，计时显示已录时长。动条不反映麦克风音量。识别失败时，点击桌宠可以重新录音。遇到密钥认证失败时，点击桌宠会打开设置。

![气泡在桌宠上方和下方的示例](docs/bubbles.png)

![偏好设置](docs/settings.png)

“测试连接”会用输入框中的新 Key 请求 DeepSeek 模型列表。输入框留空时测试当前配置。此操作不会录音、上传音频或保存密钥。验证通过只表示这次模型列表请求成功，实际转写还取决于语音接口权限和账户余额。程序重启后会重新显示“未验证”，不会自动联网测试。

**原版和新版使用同一个 Windows 凭据管理器条目**。替换或清除并保存会同时影响原版，环境变量不受影响。保存后程序会按实际识别时的读取顺序核对新 Key。出现 HTTP 401 时，请重新检查 Key 并测试连接。HTTP 402 表示余额不足，HTTP 429 表示请求过于频繁。

密钥和偏好分别保存。偏好与桌宠位置默认写入当前用户注册表 `Software\VoicePet\Rust`。如果写入失败，程序会依次尝试 `%LOCALAPPDATA%\VoicePet\Rust` 和程序旁的 `VoicePet.data\用户目录名`，下次优先读取已有文件。`Settings.json` 和 `Position.json` 只保存数字，不包含密钥。

自动复制默认关闭，启用后，清理功能只尝试移除本程序自动写入且仍未改变的文本。手动复制的文本保留。系统剪贴板历史与云同步受 Windows 或组织策略影响。

## 离线演示与自检

```powershell
.\dist\VoicePet.exe --demo
Start-Process -FilePath .\dist\VoicePet.exe -ArgumentList '--self-check','self-check.json' -Wait
```

演示模式使用模拟录音和示例文本，不访问麦克风、网络、凭据库或剪贴板，不保存偏好。自检解码内嵌图像并枚举音频输入设备，不采集声音，也不验证 API Key。

## 实现与重建

- `src/app.rs` 负责 Windows 消息、窗口生命周期、键盘操作与后台结果交付。
- `src/motion.rs` 计算待机起伏、眨眼时机、悬停和拖动姿态。桌宠隐藏后停止动作计时。
- `src/view.rs`、`src/view/floating.rs` 和 `src/draw.rs` 绘制启动台、开关、桌宠与气泡。按钮和输入框使用 Windows 控件。角色来自原项目的透明图片，背景在 `assets` 内。
- `src/session.rs` 将设备采集隔离在短生命周期子进程中，使用匿名管道传输音频。单声道 16 位采集缓冲上限为 118 秒，设备采样率限于 8–192 kHz。每次任务有独立的取消信号和结果通道。
- `src/lib.rs` 负责重采样、WAV、识别与自检。沿用原项目的 DeepSeek 语音接口，固定 HTTPS 地址，禁用重定向与自动重试。请求超时 120 秒，响应体按块读取并限制在 2 MiB 以内。
- `src/store.rs` 处理 Windows 凭据、偏好和剪贴板。程序不保存录音或转写历史。

在 Windows x64 上安装 Rust MSVC 工具链和 Windows SDK 后运行

```powershell
cargo fmt --check
cargo clippy --locked --release --all-targets -- -D warnings
cargo test --locked --release
cargo build --locked --release
New-Item -ItemType Directory -Force dist | Out-Null
Copy-Item target\release\VoicePet.exe dist\VoicePet.exe
```

测试覆盖 118 秒模拟音频、重采样通带和阻带、WAV、识别响应校验、偏好、页面绘制和录音子进程通信。离线演示已检查启动台、设置切换、唤醒、二次启动、模拟识别、编辑、关闭和退出。未使用真实录音、付费接口、真实凭据写入或系统剪贴板覆盖进行验证。没有复现原版的间歇性闪退，仍无法确定其根因。
