# <img src="assets/app.png" alt="" width="48" height="48"> SwitchBoard

SwitchBoard 是一个 Windows 托盘工具：单击通知区域的图标，就能开启或关闭当前用户的手动代理；右键菜单还能在多组预设的代理配置之间一键切换，不必反复打开系统设置。

## 使用

1. 如果仓库的 GitHub Releases 已提供 Windows x64 版本，下载并运行 `switchboard.exe`；也可以按下文从源码构建。启动后在任务栏通知区域找图标，而不是主窗口。
2. 左键单击图标切换代理。图标显示开关状态；从 Windows 设置中切换代理时，图标也会随之更新。
3. 右键单击图标打开菜单：顶部显示当前状态，已保存的代理配置列在菜单中，当前生效的那组带 ✓，单击任意一组立即切换到该配置并开启代理。
4. 菜单里的「管理代理配置…」打开管理窗口，可以新增、编辑、删除配置。退出 SwitchBoard 不会还原代理状态。

| 手动代理已开启 | 手动代理已关闭 |
| :---: | :---: |
| <img src="assets/tray-on.svg" alt="开启状态的托盘图标" width="40"> | <img src="assets/tray-off.svg" alt="关闭状态的托盘图标" width="40"> |

SwitchBoard **不提供代理服务**，只是切换 Windows 当前用户的手动代理设置（`ProxyEnable` / `ProxyServer` / `ProxyOverride`），不改自动配置脚本（PAC）。因此，关闭这个开关不等于关闭所有应用的代理。没有保存任何配置时，左键切换沿用系统设置里已填的代理地址；地址为空时拒绝开启并给出提示。

## 界面预览

![托盘菜单与代理配置管理窗口](assets/ui-profiles.svg)

左：托盘右键菜单，单击配置名立即切换。右：「管理代理配置」窗口，增删改配置，例外列表一个输入框分号分隔。示意图，实际为 Windows 原生控件，外观略有差异。

## 多组代理配置

在管理窗口里维护多组配置，每组包含名称、代理地址和「不使用代理的地址」例外列表：

- 例外列表就是一个输入框，多条用英文分号 `;` 分隔（逗号、换行也认），保存时自动去重并校验格式，支持 `*` 通配，`<local>` 表示本地地址直连。
- 新增配置时例外列表预填 `<local>`、`localhost`、`127.0.0.1`、`*.local`，可删改；编辑已有配置不会自动补。
- 编辑当前正在用的配置且代理开着时，保存后立即按新地址生效；删除当前配置不会改变正在生效的代理状态，菜单里会显示为「自定义」。
- 有未保存修改时，切换配置、新增、取消或关闭窗口都会先弹窗确认（保存 / 不保存 / 取消），不会静默丢弃；「保存」只在有修改时可用，改回原样自动恢复。新增时「删除」位置变为「取消」，可回到之前选中的配置。

配置保存在 `%APPDATA%\SwitchBoard\config.toml`，也可以直接编辑文件（重启后生效）：

```toml
[[proxy.profiles]]
name = "公司"
server = "10.0.0.1:8080"
override = "<local>;localhost;*.local"

[[proxy.profiles]]
name = "家里"
server = "127.0.0.1:7890"
```

`override` 是 Windows 的分号分隔格式，可省略。注意：在管理窗口里保存会重写整个 `config.toml`，文件里的注释和未知字段不会保留。

## 从源码构建

在 Windows x64 上准备好 Rust stable（MSVC 工具链）、Visual Studio C++ 构建工具和 Windows SDK，然后在仓库根目录运行：

```powershell
cargo test --locked
cargo build --locked --release --target x86_64-pc-windows-msvc
.\target\x86_64-pc-windows-msvc\release\switchboard.exe
```

## 许可证

[MIT License](LICENSE)。
