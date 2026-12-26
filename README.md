<div align="center">
  <img src="assets/fox.svg" width="82" height="82" alt="卸载狐">
  <h1>Fox Uninstaller · 卸载狐</h1>
  <p>Windows 10 / 11 x64 单文件卸载工具，用 Rust 和原生 Win32 编写。</p>
  <p><a href="https://github.com/awp0721/FoxUninstaller/releases/latest/download/FoxUninstaller.exe"><strong>下载 FoxUninstaller.exe</strong></a> · <a href="https://github.com/awp0721/FoxUninstaller/releases">版本记录与 SHA-256</a> · <a href="LICENSE">MIT 许可</a></p>
</div>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/preview-dark.png">
  <img src="assets/preview.png" alt="卸载狐主窗口，展示搜索、软件列表和卸载选项">
</picture>

截图使用虚构数据。下载一个 EXE 即可使用，无需安装 Rust、.NET、WebView2 或附带的运行库。主程序按当前用户权限运行，没有后台服务、自动启动项、遥测或自动更新。

## 日常使用

| 需要做什么 | 操作 |
| --- | --- |
| 查找软件 | 搜索名称、发布者或版本。多个关键词用空格分隔。点击表头排序，点击标签切换安装范围。 |
| 常规卸载 | 选中一项，点击「卸载」或双击。核对程序路径和参数，再启动软件登记的卸载器。 |
| 批量卸载 | 勾选多行或使用 Ctrl、Shift 多选，点击「批量卸载」。在确认清单中可取消个别项目。 |
| 扫描残留 | 已安装时点击「扫描残留」可预览相关路径。确认卸载成功后会自动重新扫描，所有清理项默认不勾选。 |
| 卸载器丢失或损坏 | 退出软件，选中单个普通桌面应用，点击「强制卸载」。核对每条路径后再勾选、确认隔离。 |
| 撤销隔离或释放空间 | 打开「恢复中心」，选中隔离项并选择「恢复所选」或「永久清理」。小窗口可从右上角菜单进入。 |
| 切换外观 | 点击太阳或月亮图标切换深浅色。右上角菜单可恢复「跟随系统外观」。 |

**队列一次只启动一个卸载器。** 每次启动前重新核对登记内容。卸载器返回 0 且原登记已消失，才会继续下一项。用户取消、进程无法跟踪、要求重启或结果不明确时，队列会停止。「停止队列」保留当前卸载器，让它自行结束。某些程序会把工作交给另一个进程，此时可等它结束后按 F5，再从菜单选择「重新扫描上次卸载的残留」。

## 强制卸载和恢复

强制卸载不会启动原卸载器。它会列出符合规则的目录、软件设置和卸载登记，按选择逐项隔离。**只选卸载登记会隐藏条目，程序文件仍然保留。** 如果选中的目录或设置隔离失败，卸载登记会保留。Windows Installer 管理的程序请使用常规卸载。系统组件、补丁和标记为不可移除的项目默认隐藏，可从菜单打开只读视图。

<details>
<summary>查看强制卸载清单和恢复中心</summary>

![深色模式下的强制卸载清单，默认没有勾选项目](assets/review.png)

![恢复中心展示隔离项目的原路径与时间](assets/recovery.png)

</details>

- **核对候选项。** 扫描检查登记的安装路径、常见程序目录、当前用户的应用数据、开始菜单、ProgramData 和 Software 注册表项。采用软件名匹配，也会核对登记目录与卸载程序、图标文件的所在位置。已知共享路径、目录链接、系统路径和无法安全判断的项目会跳过。候选项可能包含个人设置、存档和工作文件，请先备份重要数据。
- **隔离后仍占空间。** 目录和注册表项在原父级下改名为 `.FoxUndo-` 加随机标识。程序会在 `%LOCALAPPDATA%\FoxUninstaller\Recovery` 写入受当前 Windows 账户保护的恢复清单。请保留清单和隔离项，使用同一账户恢复，其他账户无法直接使用这些清单。恢复不会覆盖原位置的新文件或登记。
- **永久清理不可撤销。** 仅对经过核验并再次确认的隔离项生效，不进入回收站。文件被占用或权限不足时，个别项目可能只清理了一部分，请检查每项结果。恢复中心只能撤销卸载狐自己的隔离操作，无法撤销第三方卸载器的操作。
- 手动选择的外观偏好保存在 `HKCU\Software\FoxUninstaller` 的 `DarkMode` 值中。切回跟随系统会移除该值。单文件指分发和启动只需一个 EXE。

## 当前范围

支持当前用户和本机 32 / 64 位卸载注册记录。安装日期、版本和大小来自软件登记的数据，未知值显示为 `—`。常规 EXE 使用独立的程序路径与参数，MSI 使用系统的 `msiexec.exe /x {产品代码}`。仅应运行可信的卸载器。若卸载命令缺失、使用脚本宿主或路径无法可靠解析，可从菜单进入 Windows 应用设置。

本版不直接管理 Microsoft Store 包，不终止进程，不移除服务和驱动，不绕过 Windows 权限检查。部分机器级项目需要额外权限。主窗口和操作清单支持深色模式，系统确认框和厂商卸载器使用各自的外观。

## 快捷键

| 快捷键 | 操作 |
| --- | --- |
| Ctrl + F / Esc | 聚焦搜索框 / 清空搜索或关闭清单 |
| F5 | 刷新软件列表 |
| Ctrl + A | 在列表中全选当前可见项 |
| 空格 | 切换当前行的勾选状态 |
| Enter | 在搜索框中进入列表，在列表中查看单项详情 |
| Delete | 打开单项或批量卸载确认 |

排序时保留所选软件。修改搜索词时清空选择，避免误操作。清单中可点击复选框或按空格勾选，单击文字可查看并复制下方的完整路径。

## 从源码构建

需要 Windows x64、Rust stable MSVC、Visual Studio C++ 构建工具和 Windows SDK。从项目根目录执行命令，以便 Cargo 读取 `.cargo/config.toml` 中的静态运行库设置。

```powershell
cargo build --release --locked --target x86_64-pc-windows-msvc
```

构建结果位于 `target\x86_64-pc-windows-msvc\release\FoxUninstaller.exe`。要检查格式、运行 Clippy 与测试、构建、执行隐藏窗口自检并输出 SHA-256，可执行下面的脚本。首次构建需要下载依赖，缓存齐全后可加 `-Offline`。

```powershell
.\scripts\release.ps1
```

脚本将通过检查的 EXE 复制到 `dist\FoxUninstaller.exe`。对单文件运行 `--check` 会在内存中绘制首次加载画面和软件列表，并检查窗口与图标资源。返回码 0 表示通过。

发布前建议在交互式 Windows 桌面上运行 `.\scripts\release.ps1 -TestLaunch`。它会显示真实窗口，等列表加载完毕，验证搜索、恢复列表和正常退出。只需复测已构建的程序时，可直接运行 `.\scripts\test-launch.ps1`。该检查只操作它自己启动的窗口。

测试对真实卸载信息只读。写入测试使用项目 `target` 下的独立目录和以随机标识命名的临时 HKCU 注册表项，进程测试只启动测试程序自身作为模拟卸载器。目录链接测试可使用 Windows PowerShell 在测试目录中建立联接。可选的全列表只读检查仅打印汇总数字。

```powershell
cargo test --locked --target x86_64-pc-windows-msvc desktop_scan_coverage -- --ignored --nocapture
```

## 代码与反馈

- `src/registry.rs`、`src/catalog.rs` 负责枚举、过滤和排序。`src/command.rs`、`src/native.rs` 与 `src/batch.rs` 负责解析、确认和顺序执行。
- `src/cleanup/` 包含匹配规则、文件和注册表隔离、恢复清单及测试。`src/ui/` 实现原生窗口、虚拟列表、主题与操作清单。
- `assets/` 包含已生成的图标和嵌入资源。只有重新从 SVG 生成 ICO 时才需要 Node.js 和 sharp。

欢迎在 [Issues](https://github.com/awp0721/FoxUninstaller/issues) 反馈问题。请提供版本号、Windows 版本、复现步骤和错误信息。截图或日志中请遮盖个人路径、账户、许可证和密钥。

本项目使用 [MIT 许可](LICENSE)。Windows API 绑定的许可见 [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt)。
