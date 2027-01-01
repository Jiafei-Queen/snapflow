# Linux 打包

`tools/package/linux-deb.sh` 将 release 二进制、桌面文件、hicolor 图标与文档组装为 Debian 包。脚本只依赖 Debian 自带的 `dpkg-deb`、`dpkg-shlibdeps` 和 Cargo，不依赖 `fakeroot` 或 `dpkg-buildpackage`。

## 用法

```bash
# 构建 release 并生成 dist/snapflow_0.1.0_amd64.deb
tools/package/linux-deb.sh

# 复用已有的 target/release/snapflow
tools/package/linux-deb.sh --no-build

# 指定输出目录或包版本
tools/package/linux-deb.sh --out /tmp/snapflow-dist --version 0.1.0
```

`SNAPFLOW_DEB_MAINTAINER` 可覆盖 control 文件中的 `Maintainer` 字段；默认使用仓库维护者。

## 产物结构

```text
/usr/bin/snapflow
/usr/share/applications/snapflow.desktop
/usr/share/doc/snapflow/README.md
/usr/share/icons/hicolor/<size>x<size>/apps/snapflow.png
/usr/share/icons/hicolor/scalable/apps/snapflow.svg
/usr/share/icons/hicolor/symbolic/apps/snapflow-symbolic.svg
```

`snapflow.desktop` 包含 `X-KDE-DBUS-Restricted-Interfaces=org.kde.KWin.ScreenShot2`，且 `Exec=/usr/bin/snapflow` 使用绝对路径，满足 KWin 的桌面身份检查（KWin 不解析 `PATH` 中的裸命令）。包依赖由 `dpkg-shlibdeps` 根据 release 二进制自动计算；`xdg-desktop-portal` 与 `xdg-desktop-portal-kde` 作为 `Recommends` 提供快捷门户支持。

## 安装与卸载

```bash
sudo apt install ./dist/snapflow_0.1.0_amd64.deb
snapflow run
sudo apt remove snapflow
```

OCR 与翻译模型不随包内置，首次使用通过控制台引导或 `snapflow models install ...` 下载到用户配置目录。
