# Linux 打包

## 支持范围

- 当前支持：Debian 系 `.deb`，由 `./mach package deb` 构建。
- 后续支持目标（尚未实现）：RPM（Fedora、openSUSE 等使用 Plasma 6 的发行版）与 Arch Linux `pkg.tar.zst`（Arch、Manjaro 等使用 Plasma 6 的发行版）。两者计划同样安装到 `/usr/bin/snapflow` 并复用同一套桌面文件与图标，保持 KWin 桌面身份检查一致。
- 暂不计划：AppImage。SnapFlow 需要常驻进程、登录自启动和稳定的桌面身份，KWin `ScreenShot2` 受限接口也要求可执行文件路径与桌面文件 `Exec` 一致；AppImage 的临时挂载路径与这些需求不匹配，且当前依赖主要由系统桌面栈提供，打包自带依赖的收益有限。

## Debian 包

`./mach package deb` 将 release 二进制、桌面文件、hicolor 图标与文档组装为 Debian 包。命令只依赖 Debian 自带的 `dpkg-deb`、`dpkg-shlibdeps`、Python 3 和 Cargo，不依赖 `fakeroot` 或 `dpkg-buildpackage`。

## 用法

```bash
# 构建 release 并生成 dist/snapflow_0.1.0_amd64.deb
./mach package deb

# 复用已有的 target/release/snapflow
./mach package deb --no-build

# 指定输出目录或包版本
./mach package deb --out /tmp/snapflow-dist --version 0.1.0
```

`SNAPFLOW_DEB_MAINTAINER` 可覆盖 control 文件中的 `Maintainer` 字段；默认使用仓库维护者。

## 产物结构

```text
/usr/bin/snapflow
/usr/lib/snapflow/libwebgpu_dawn.so    # 仅 amd64（随 WebGPU GPU 后端分发，由 RPATH $ORIGIN/../lib/snapflow 加载）
/usr/share/applications/snapflow.desktop
/usr/share/doc/snapflow/README.md
/usr/share/icons/hicolor/<size>x<size>/apps/snapflow.png
/usr/share/icons/hicolor/scalable/apps/snapflow.svg
/usr/share/icons/hicolor/symbolic/apps/snapflow-symbolic.svg
```

`snapflow.desktop` 包含 `X-KDE-DBUS-Restricted-Interfaces=org.kde.KWin.ScreenShot2`，且 `Exec=/usr/bin/snapflow desktop start` 首参数使用绝对路径，满足 KWin 的桌面身份检查（KWin 不解析 `PATH` 中的裸命令）。`amd64` 包默认启用 `desktop,webgpu` 构建，将 `libwebgpu_dawn.so` 装入私有库目录 `/usr/lib/snapflow/` 并在二进制中写入 `$ORIGIN/../lib/snapflow` `RUNPATH`，同时在 `Recommends` 中附带 `libvulkan1`；`arm64` 现阶段保持纯 CPU 构建。包依赖由 `dpkg-shlibdeps` 根据 release 二进制自动计算；`xdg-desktop-portal` 与 `xdg-desktop-portal-kde` 作为 `Recommends` 提供快捷门户支持。

## 安装与卸载

```bash
sudo apt install ./dist/snapflow_0.1.0_amd64.deb
snapflow desktop start
sudo apt remove snapflow
```

OCR 与翻译模型不随包内置，首次使用通过控制台引导或 `snapflow models install ...` 下载到用户配置目录。
