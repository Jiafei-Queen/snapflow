# Windows 安装包与分发

SnapFlow 在 Windows 上提供三类构建产物，统一由 `mach.bat`（或非 Windows 主机的 `./mach`）管理：

- **桌面安装包（推荐普通用户）**：`mach.bat package windows` 生成 Inno Setup 安装向导 `dist\SnapFlow-<版本>-windows-<架构>-setup.exe`。使用无控制台启动器 `snapflow-gui.exe` 避免 ConPTY 闪窗。`x86_64` MSVC 安装包默认启用 `desktop,webgpu`（静态链接 ORT + 同目录 `webgpu_dawn.dll`、`dxcompiler.dll` 与 VC++ 运行时，支持实验性 WebGPU GPU 加速）；`aarch64`（及 MinGW）安装包保持纯 CPU，将官方 `onnxruntime.dll` 与 VC++ 运行时随安装目录分发，均不再向 `%LOCALAPPDATA%` 释放 DLL。
- **完整单二进制（便携版）**：`mach.bat build --release`（默认 `portable` 档位）生成单个纯 CPU `snapflow.exe`，将 64 位 Windows 官方 ORT 与 VC++ 运行时内嵌在二进制中，首次运行按 SHA-256 释放到 `%LOCALAPPDATA%\SnapFlow\runtime\<sha256>\`。
- **精简 CLI 二进制**：`mach.bat package cli` 生成纯 CPU 无头 CLI 压缩包 `dist\snapflow-cli-<版本>-windows-<架构>.zip`，剥离 Slint 与桌面依赖，保留 `ocr`、`models` 与本地翻译核心。

## 打包前置条件

在 Windows 主机上构建桌面安装包需要：

1. Rust 工具链与 Windows SDK（MSVC）或 LLVM-MinGW（用于编译二进制与 `.rc` 资源）。
2. 已拉取目标架构的官方 ONNX Runtime 与 VC++ 运行时 DLL：
   ```cmd
   mach.bat fetch ort --arch x86_64
   ```
   （ARM64 请改为 `--arch aarch64`。）
3. [Inno Setup 6.3+](https://jrsoftware.org/isinfo.php)（支持 6.3+ 与 7.x；`ISCC.exe` 在 `PATH` 中，或位于默认安装目录 `Inno Setup 7` / `Inno Setup 6` 下）。

执行 `mach.bat doctor` 可一次检查 Rust、Windows ORT 与 `iscc` 状态。

## 用法

```cmd
:: 构建 desktop 档位 snapflow.exe + snapflow-gui.exe 并生成安装包
mach.bat package windows

:: 指定架构或 Rust target triple
mach.bat package windows --arch x86_64 --target x86_64-pc-windows-msvc

:: 复用已有的 target\release\{snapflow,snapflow-gui}.exe
mach.bat package windows --no-build

:: 仅组装暂存目录，不调用 Inno Setup（非目标架构/平台需显式传 --target）
mach.bat package windows --target x86_64-pc-windows-msvc --stage-only --no-build

:: 指定输出目录或 ISCC.exe 路径
mach.bat package windows --out C:\temp\snapflow-dist --iscc "C:\Tools\Inno Setup 6\ISCC.exe"
```

## 安装目录结构

安装向导采用双模式权限（`PrivilegesRequired=lowest` + `PrivilegesRequiredOverridesAllowed=dialog`）：

- **仅为当前用户安装（无需 UAC）**：默认安装到 `%LOCALAPPDATA%\Programs\SnapFlow\`
- **为所有用户安装（触发 UAC）**：默认安装到 `C:\Program Files\SnapFlow\`

安装后的目录布局（`x86_64` MSVC 启用 WebGPU；`aarch64` 为纯 CPU 动态加载，含 `onnxruntime.dll` 且不含 `webgpu_dawn.dll` / `dxcompiler.dll` / `vcruntime140_1.dll`）：

```text
<安装目录>\
  snapflow.exe                # 桌面安装包主程序（x86_64 MSVC 静态链接 ORT+WebGPU，aarch64 动态加载 onnxruntime.dll；保留 console 子系统供 CLI 使用）
  snapflow-gui.exe            # windows 子系统启动器（crates/win-launcher），无终端闪窗
  webgpu_dawn.dll             # 仅 x86_64 MSVC（WebGPU Dawn 运行时）
  dxcompiler.dll              # 仅 x86_64 MSVC（Dawn D3D12 着色器编译器）
  onnxruntime.dll             # 仅 aarch64 / MinGW（官方纯 CPU ONNX Runtime）
  vcruntime140.dll
  vcruntime140_1.dll          # 仅 x86_64
  msvcp140.dll
  msvcp140_1.dll
  README.md
  licenses\
    ONNX_RUNTIME_LICENSE
    ThirdPartyNotices.txt
    VC_RUNTIME_LICENSE.rtf
```

## GUI 启动器与登录自启

- `snapflow.exe` 保留 Windows console 子系统，确保勾选“Add SnapFlow CLI to PATH”后，在 PowerShell / CMD / 自动脚本中运行 `snapflow ocr`、`snapflow models` 时能直接输出并正常返回退出码。
- 开始菜单快捷方式、可选桌面快捷方式与安装结束后的启动选项均指向 `snapflow-gui.exe`。该启动器以 `windows` 子系统编译，不创建任何控制台，启动同目录的 `snapflow.exe` 时附加 `CREATE_NO_WINDOW`、始终注入 `SNAPFLOW_GUI_LAUNCHER=1` 并重定向标准流到空设备：
  - 无参数启动（双击图标 / 开始菜单）：额外注入 `SNAPFLOW_DESKTOP_LAUNCH=1`，按 `[general] open_console_on_launch` 打开控制台或驻留托盘。
  - 带参数启动（如 `snapflow-gui.exe desktop start`）：原样转发参数给 `snapflow.exe`。
  - 早期崩溃捕获：拉起 `snapflow.exe` 前设置 `SEM_FAILCRITICALERRORS`（由子进程继承以抑制系统加载器重复的英文缺 DLL 弹窗），并保留约 2 秒的 `try_wait` 观察窗口（不挂载输出管道，避免退出后触发 `BrokenPipe`）。若子进程在此期间以非 `0` 且非 `2`（`EXIT_CODE_REPORTED`）的退出码中止（例如缺少运行库 DLL 返回 `0xC0000135`、架构异常 `0xC000007B` 或早期崩溃），由启动器自行向 `%LOCALAPPDATA%\SnapFlow\Logs\startup.log`（回退 `%APPDATA%` 与临时目录）追加一条 `early_exit` 日志并弹出原生 `MessageBoxW`；弹窗仅在实际写入成功后显示日志路径。启动器自身找不到或无法拉起 `snapflow.exe` 时同样以 `launcher_error` 落盘并提示。加载器级缺 DLL 时 `snapflow.exe` 尚未执行任何代码，因此这类日志必须由启动器记录。
- 登录自启（`src/platform/autostart.rs`）在写入 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 时检测同目录是否存在 `snapflow-gui.exe`：安装版写入 `"<安装目录>\snapflow-gui.exe" desktop start`，便携单二进制仍写入 `"<exe 路径>" desktop start`。

## 可执行文件资源与 Manifest

在 Windows 主机编译时，`build.rs` 与 `crates/win-launcher/build.rs` 通过 `winresource` 为 `snapflow.exe` 和 `snapflow-gui.exe` 嵌入：

- 应用图标：`assets/icons/app/windows/snapflow.ico`
- 应用清单：`assets/windows/snapflow.exe.manifest`（声明 `PerMonitorV2` DPI 感知、`asInvoker` 权限级别、Windows 10/11 兼容 GUID 与 `longPathAware`）
- 版本信息：来自 `Cargo.toml` 的版本号与产品/文件描述

## 卸载与升级

- 安装包使用固定 `AppId`，覆盖升级复用原安装记录。
- 卸载时在 `usUninstall` 阶段先尝试静默调用 `snapflow.exe desktop stop`，在 Windows 单实例命名管道尚未接入前若返回非零则兜底执行 `taskkill /F /IM snapflow.exe` 释放托盘常驻进程，并随后移除用户/系统 `PATH`（以便 `ChangesEnvironment=yes` 广播环境变量更新）与指向当前安装目录的 `HKCU\...\Run\SnapFlow` 登录自启项（不会误删其他路径便携版的自启项）。文件项同时带有 `uninsrestartdelete` 兜底。
- 覆盖升级阶段由 Inno Setup 的 `CloseApplications=yes` 借助 Restart Manager 处理占用中的文件。

## 代码签名与 SmartScreen

未签名的 `.exe` 安装包在首次下载运行时可能触发 Windows Defender SmartScreen 警告。正式发布时可在生成 `dist\SnapFlow-<版本>-windows-<架构>-setup.exe` 后（及打包前对 `snapflow.exe`、`snapflow-gui.exe`）使用 `signtool.exe` 或 Azure Trusted Signing 进行 Authenticode 签名与时间戳签章。
