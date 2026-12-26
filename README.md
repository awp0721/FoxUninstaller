# Fox Uninstaller · 卸载狐

Windows 10 / 11 x64 的单文件桌面软件卸载工具。运行 `FoxUninstaller.exe` 即可使用，无需安装 Rust、.NET 或 WebView2。

![卸载狐窗口预览，使用模拟软件记录](assets/preview.png)

预览使用虚构数据。实际列表来自当前电脑。

## 使用

1. 输入软件名、发布者或版本。用空格分开多个关键词，所有关键词都匹配的项目会保留。
2. 选择安装范围，点击表头排序。再次点击同一列可反向排序。
3. 选中软件后打开「详情」，查看安装目录和登记的卸载命令。安装程序未提供目录时，「打开目录」不可用。
4. 点击「卸载」或双击软件。请核对确认窗口中的程序路径和参数，再选择是否继续。默认选项为取消。
5. 卸载器退出后列表会刷新。如果厂商的程序又启动了另一个进程，等操作完成后按 F5 再确认一次。

| 快捷键 | 操作 |
| --- | --- |
| Ctrl + F | 聚焦搜索框并选中文字 |
| Esc | 清空搜索 |
| F5 | 重新扫描 |
| Enter 或 ↓ | 从搜索框进入列表 |
| Enter | 查看选中软件的详情 |
| Delete | 请求卸载，仍需确认 |

## 数据与安全边界

- 枚举当前用户和本机的 32 / 64 位卸载注册记录。系统组件和补丁默认隐藏，可在右上角菜单中只读查看。
- 安装日期和估计大小取自软件登记的数据。未知值用 `—` 表示，大小合计仅计入已知项。
- 主程序按当前用户权限运行。常规 EXE 使用注册的独立可执行路径和参数，MSI 使用系统的 `msiexec.exe /x {产品代码}`。卸载器可能自行请求管理员授权。
- 找不到程序、命令需要脚本宿主或无法可靠判断路径时，相关项目只供查看。可从菜单进入 Windows 应用设置。
- 不直接删除文件或注册表项，不提供强制删除、批量静默卸载、残留清理或 Microsoft Store 包管理。实际卸载行为由第三方卸载器决定，卸载狐不提供回滚。
- 程序没有后台服务、自动启动项、遥测或自动联网更新。仅应运行你信任的卸载器。

## 从源码构建

需要 Windows x64、Rust stable MSVC、Visual Studio C++ 构建工具和 Windows SDK。请从项目根目录执行命令，使 Cargo 读取 `.cargo/config.toml` 中的静态运行库设置。

```powershell
cargo build --release --locked --target x86_64-pc-windows-msvc
```

可执行文件生成于 `target\x86_64-pc-windows-msvc\release\FoxUninstaller.exe`。只需分发这一个文件。

如需同时检查格式、运行 Clippy 和测试、构建并自检，在 PowerShell 中执行下面的脚本。首次构建需要下载 Cargo 依赖，缓存齐全后可加 `-Offline`。

```powershell
.\scripts\release.ps1
```

通过检查后，脚本会把发布版复制到 `dist\FoxUninstaller.exe` 并输出 SHA-256。要单独检查一份便携版，可以运行以下命令。返回码 0 表示隐藏窗口、图标资源和软件列表初始化成功。

```powershell
$p = Start-Process -FilePath .\dist\FoxUninstaller.exe -ArgumentList '--check' -Wait -PassThru
$p.ExitCode
```

测试对真实卸载记录只读。启动测试仅调用测试程序自身，测试版的确认框自动取消。测试不执行电脑上任一已安装软件的卸载命令。

## 代码结构

- `src/registry.rs` 读取、合并和复核卸载记录。
- `src/catalog.rs` 管理过滤、排序和统计。
- `src/command.rs` 解析卸载命令并生成可供确认的执行计划。
- `src/native.rs` 封装图标、系统对话框和进程句柄。
- `src/ui/` 实现原生 Win32 窗口、虚拟列表、后台扫描与控件测试。
- `assets/` 保存图标与嵌入的 Windows 资源。仓库包含构建所需的 ICO，只有重新导出 SVG 时才需要 Node.js 和 sharp。

## 许可

本项目采用 [MIT 许可](LICENSE)。Windows API 绑定的许可见 [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt)。
