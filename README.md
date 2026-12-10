# <img src="assets/app.png" alt="" width="48" height="48"> SwitchBoard

SwitchBoard 是一个 Windows 托盘工具：单击通知区域的图标，就能开启或关闭当前用户的手动代理，不必反复打开系统设置。

## 使用

1. 如果仓库的 GitHub Releases 已提供 Windows x64 版本，下载并运行 `switchboard.exe`；也可以按下文从源码构建。启动后在任务栏通知区域找图标，而不是主窗口。
2. 左键单击图标切换代理。图标显示开关状态；从 Windows 设置中切换代理时，图标也会随之更新。
3. 右键单击图标可从菜单切换代理或退出。退出 SwitchBoard 不会还原代理状态。

| 手动代理已开启 | 手动代理已关闭 |
| :---: | :---: |
| <img src="assets/tray-on.svg" alt="开启状态的托盘图标" width="40"> | <img src="assets/tray-off.svg" alt="关闭状态的托盘图标" width="40"> |

SwitchBoard **不提供代理服务**。使用前请先在 Windows 的「设置 → 网络和 Internet → 代理」中填好手动代理地址和端口。工具只切换当前用户的 `ProxyEnable`，不会改写代理地址、例外列表或自动配置脚本（PAC）。因此，关闭这个开关不等于关闭所有应用的代理。

## 从源码构建

在 Windows x64 上准备好 Rust stable（MSVC 工具链）、Visual Studio C++ 构建工具和 Windows SDK，然后在仓库根目录运行：

```powershell
cargo test --locked
cargo build --locked --release --target x86_64-pc-windows-msvc
.\target\x86_64-pc-windows-msvc\release\switchboard.exe
```

## 许可证

[MIT License](LICENSE)。
