//! Display-only explanations from the reviewed snapshot. Never open a target,
//! copy command arguments, or turn display text into permission to isolate.
use super::{
    Candidate, Contents, Target,
    deep::{Finding, Kind, components::Slot},
    keys, rules,
};
use crate::{
    catalog::{Entry, Source},
    command,
};
use std::path::Path;
use windows_sys::Win32::System::Registry::{KEY_WOW64_32KEY as X86, KEY_WOW64_64KEY as X64};

fn registration(source: &Source) -> &'static str {
    match (source.user, source.view) {
        (true, _) => "当前账户（HKCU）",
        (false, X86) => "全机（HKLM 32 位视图）",
        (false, X64) => "全机（HKLM 64 位视图）",
        _ => "全机（HKLM）",
    }
}

// A machine installation may also generate a per-user entry. Do not infer
// the owner of a file on a shared desktop from the app's registry hive.
fn target_scope(target: &Target) -> Option<&'static str> {
    let user = match target {
        Target::Key(k) | Target::VerifiedKey(k) => k.user,
        Target::Install(s) => s.key.user,
        Target::Binding(b) => b.user,
        Target::Run(v) => v.user,
        Target::StartupLink(_)
        | Target::VerifiedFolder(
            _,
            Contents::Vacated | Contents::Menu | Contents::Child | Contents::Cache,
        ) => true,
        Target::Service(_)
        | Target::VerifiedFolder(_, Contents::Empty | Contents::VacatedPublic) => false,
        Target::Retired(link) if link.public_shortcut() => false,
        Target::Task(_)
        | Target::Folder(_)
        | Target::Shortcut(_)
        | Target::UninstallLink(_)
        | Target::Retired(_) => {
            return None;
        }
    };
    Some(if user { "当前账户" } else { "全机" })
}

fn folder_basis(app: &Entry, dir: &Path) -> &'static str {
    let id = rules::reference_path(dir);
    let matches = |p: &Path| rules::reference_path(p) == id;
    let inside = |p: &Path| p.parent().is_some_and(matches);
    let install = app.location.as_deref().is_some_and(matches);
    let icon = command::icon_location(&app.icon).is_some_and(|(file, _)| {
        file.extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
            && inside(&file)
    });
    // Do not ask Windows for the MSI host's directory, or search arguments
    // for a string resembling the candidate path.
    let remover = command::split_command(app.command.trim()).is_some_and(|(path, _)| {
        Path::new(path).file_name().is_some_and(|name| {
            !name.eq_ignore_ascii_case("msiexec") && !name.eq_ignore_ascii_case("msiexec.exe")
        }) && command::plan(app).is_ok_and(|plan| inside(&plan.file))
    });
    match (install, icon, remover) {
        (true, true, true) => "安装位置、图标程序和卸载器指向同一目录。目录内仍可能含个人文件。",
        (true, true, _) => "安装位置与图标程序所在目录一致。目录内仍可能含个人文件。",
        (true, _, true) => "安装位置与卸载器所在目录一致。目录内仍可能含个人文件。",
        (true, _, _) => "安装位置和产品名相符，未从程序或卸载器路径获得额外印证。",
        (_, true, true) => "图标程序与卸载器同目录，目录名与产品相符。仍需核对目录内容。",
        (_, true, _) => "图标程序位于同名产品目录中。仅凭程序位置不能判断全部内容的归属。",
        (_, _, true) => "卸载器位于同名产品目录中。仅凭卸载器位置不能判断全部内容的归属。",
        _ => "仅按名称找到此目录。没有安装路径佐证，请核对存档和共用数据。",
    }
}

impl Candidate {
    pub fn evidence(&self) -> String {
        let mut source = format!("卸载登记　{}", registration(&self.entry.source));
        if let Some(scope) = target_scope(&self.target) {
            source.push_str("　·　目标范围　");
            source.push_str(scope);
        }
        let basis = match &self.target {
            Target::Folder(dir) => folder_basis(&self.entry, dir),
            Target::Key(k) if k.registration => {
                "登记键与选定条目的来源一致。移走登记不能证明软件文件已卸载。"
            }
            Target::Key(k) if k.path.split('\\').count() == 3 => {
                "按发布者和产品名定位。两级名称相符也不能证明下级设置全部归此软件所有。"
            }
            Target::Key(_) => {
                "仅按产品名定位，尚无键内程序路径的独立佐证。请核对其他版本是否共用。"
            }
            Target::VerifiedKey(k) if rules::app_path(k) => {
                match keys::alias_parts(&self.stamp.identity) {
                    Some((_, "missing")) => {
                        "默认路径与登记程序一致，另一登记范围未见同名入口。扫描时程序文件已缺失。"
                    }
                    Some(_) => {
                        "默认路径与登记程序一致，另一登记范围未见同名入口。已记录程序文件标识。"
                    }
                    None => "默认路径与登记程序一致，已核对同目录卸载器和另一登记范围的同名入口。",
                }
            }
            Target::VerifiedKey(_) => {
                "逐项核对了键内字段，至少一条路径指向登记的程序或安装位置。未发现下级键。"
            }
            Target::Install(s) if s.key.user => {
                "当前账户的两个路径值与全机设置、主程序目录相符。其余子键不在此次处理范围内。"
            }
            Target::Install(s) if s.key.view == X86 => {
                "版本目录、主程序与卸载器均已确认缺失。所在固定磁盘可访问，键内仅有 Install_Dir。"
            }
            Target::Install(_) => {
                "主程序原始文件名、发布者和版本与登记相符，独立卸载器也指向同一目录。"
            }
            Target::VerifiedFolder(_, Contents::Vacated) => {
                "已对照卸载前的菜单清单、原目录标识和创建时间。该菜单当前为空，原程序、卸载器及配套文档均已确认缺失。"
            }
            Target::VerifiedFolder(_, Contents::VacatedPublic) => {
                "全机登记与卸载前的每个菜单入口均相符。原安装目录、主程序及全部入口目标已消失，原公共菜单目录标识和创建时间未变，已确认完全为空。"
            }
            Target::VerifiedFolder(_, Contents::Menu) => {
                "逐个核对了菜单入口，至少有一项直接指向主程序。目录中没有其他文件或子目录。"
            }
            Target::VerifiedFolder(_, Contents::Empty) => {
                "ProgramData 下的发布者和产品两级目录与安装位置对应，检查时目录为空。"
            }
            Target::VerifiedFolder(_, Contents::Cache | Contents::Child) => {
                "同一设置键记录了程序和数据位置。已逐项检查目录内容，并核对其他软件的缓存和日志路径。"
            }
            Target::Retired(link) if link.uses_shared_installer() => {
                "公共菜单入口与卸载前的安装实例和程序包记录相符。原实例、安装目录和关联组件登记均已消失，快捷方式身份和内容未变。只隔离该入口，保留共用安装器。"
            }
            Target::Retired(_) if self.entry.installer => {
                "卸载前核实了 MSI 产品、组件的唯一归属和文件摘要。原安装目录、产品及组件登记已消失，入口的文件标识、修改时间、内容摘要和目标均未变。只隔离该快捷方式。"
            }
            Target::Retired(_) => {
                "已对照卸载前的登记、安装目录、程序文件信息和卸载器。两次读取的入口文件标识、修改时间、内容摘要及目标一致，原盘上的入口目标、主程序和卸载器均已确认缺失。"
            }
            Target::Shortcut(_)
                if command::icon_location(&self.entry.icon).is_some_and(|(p, _)| {
                    p.extension().is_some_and(|s| s.eq_ignore_ascii_case("ico"))
                }) =>
            {
                "登记图标是独立图标文件。已用安装目录、登记键名和卸载器交叉核对真实入口。"
            }
            Target::Shortcut(_) => {
                "两次读取的目标一致，入口位置、名称和直接启动的程序均与产品对应。未使用命令参数推断。"
            }
            Target::UninstallLink(_) => {
                "两次读取均指向卸载命令登记的程序，入口名称和位置与产品对应。核对时未启动它。"
            }
            Target::StartupLink(_) => {
                "位于当前账户的启动目录，入口名称与产品相符，目标直接指向登记程序。"
            }
            Target::Run(_) => {
                "Run 值直接指定登记程序，未通过脚本或其他启动器转发。只接受无参数或单个已知开关。"
            }
            Target::Task(_) => {
                "当前账户以普通权限运行，任务仅有一条直接启动操作。检查时已启用、未运行。"
            }
            Target::Service(unit) if unit.driver() => {
                "驱动文件名及所在目录与产品相符。已核对服务管理器、驱动登记及设备依赖。"
            }
            Target::Service(_) => {
                "服务程序及图标程序指向登记的安装目录。服务配置与注册表相符，未发现依赖服务或设备。"
            }
            Target::Binding(b) => match b.slot {
                Slot::Inproc | Slot::Local => {
                    "组件服务器位于登记的产品目录。已核对全机和当前账户两种视图中的同名类和关联引用。"
                }
                Slot::Application | Slot::ProgId => {
                    "打开命令指向登记的主程序。已核对全机同名登记、扩展名和用户默认选择。"
                }
                Slot::Shared => {
                    "DLL 文件名与产品目录对应，另一注册表视图未发现同路径计数。引用计数为零。"
                }
                Slot::Layers => "按程序完整路径核对兼容性选项。其他登记范围及视图未见同路径设置。",
                Slot::Display if b.paired() => {
                    "同一程序路径下仅有显示名和公司两个字段，均已与产品信息核对。"
                }
                Slot::Display => {
                    "程序完整路径与登记一致，其缓存仅含显示名，内容与产品目录名或程序名相符。"
                }
            },
        };
        format!("{source}\n归属依据　{basis}")
    }
}

impl Finding {
    pub fn evidence(&self) -> String {
        // A Finding does not carry the private fields used for a positive
        // match. Explain the limit, never guess a failed check from prose.
        let status = if self.protected {
            "自动保护"
        } else {
            "只读线索"
        };
        let mut source = format!("{status}　·　卸载登记　{}", registration(&self.source));
        if !self.additional.is_empty() {
            source.push_str(&format!("　·　共 {} 处引用", self.additional.len() + 1));
        }
        let limit = match self.kind {
            Kind::Folder => "需分别确认目录及其内容的归属。单个入口可处理不代表可移动整个目录。",
            Kind::Preferences => {
                "同名设置可能包含其他产品、版本或个人数据。单独核实的路径值不代表整个键可移走。"
            }
            Kind::Service => "需核实程序缺失、服务已停止且为手动启动，并排除其他服务和设备依赖。",
            Kind::Driver => "驱动名相符不足以确认归属。还需排除启动依赖、设备绑定和系统用途。",
            Kind::SharedDll => "文件缺失和引用计数为零均需确认，其他视图的同路径登记也会影响判断。",
            Kind::Startup => "需确认启动范围、执行目标和参数。间接调用及一次性启动项保留。",
            Kind::Task => {
                "单条操作指向软件也不能证明整个任务归它所有。还需核对账户、权限和所有操作。"
            }
            Kind::AppPath => "需同时核对默认程序、搜索目录、额外字段及另一登记范围的同名入口。",
            Kind::Association => "打开命令可能被多个扩展名或默认选择引用，需排除关联共用。",
            Kind::Com => "其他软件可通过类标识使用该组件。仅凭服务器路径无法排除共用。",
            Kind::Compatibility => {
                "同一路径可能被新版本沿用。还需核实程序缺失、选项内容及其他范围的登记。"
            }
            Kind::MuiCache => "显示缓存可在程序移除后保留，需核对程序路径、缺失状态及配套字段。",
            Kind::Shortcut => {
                "需核对入口位置、名称、目标及参数。指向产品目录中的文件不足以证明入口归属。"
            }
        };
        format!("{source}\n核对条件　{limit}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        catalog::fixture,
        cleanup::{KeyPath, Stamp},
    };

    fn candidate(target: Target) -> Candidate {
        let mut entry = fixture("Harbor Mail", "Harbor LLC", "1.2", None, false);
        entry.source.view = X86;
        entry.command = r#""E:\Harbor Mail\remove.exe" --token secret-token"#.into();
        Candidate {
            entry,
            target,
            stamp: Stamp {
                identity: String::new(),
                revision: 0,
            },
        }
    }

    #[test]
    fn directory_evidence_uses_the_program_position_and_exact_parent_only() {
        let mut row = candidate(Target::Folder(r"E:\Harbor Mail".into()));
        row.entry.location = Some(r"E:\Harbor Mail\".into());
        row.entry.icon = r#""E:\Harbor Mail\HarborMail.exe",0"#.into();
        let detail = row.evidence();
        assert!(detail.contains("图标程序和卸载器"));
        assert!(!detail.contains("secret-token"));
        row.entry.location = None;
        row.entry.command = r#""E:\Other\remove.exe" "E:\Harbor Mail\private.exe""#.into();
        row.entry.icon = r"E:\Harbor Mail Pro\HarborMail.exe".into();
        let detail = row.evidence();
        assert!(detail.contains("仅按名称"));
        assert!(!detail.contains("private.exe"));
        row.entry.command = r#""E:\Harbor Mail\msiexec.exe" /x secret"#.into();
        assert!(row.evidence().contains("仅按名称"));
    }

    #[test]
    fn evidence_distinguishes_source_hive_name_match_and_reviewed_alias() {
        let mut key = KeyPath {
            user: true,
            view: X64,
            registration: false,
            path: r"Software\Harbor Mail".into(),
        };
        let mut row = candidate(Target::Key(key.clone()));
        let detail = row.evidence();
        assert!(detail.contains("HKLM 32 位视图"));
        assert!(detail.contains("目标范围　当前账户"));
        assert!(detail.contains("仅按产品名"));
        key.path = format!(r"{}\HarborMail.exe", rules::APP_PATHS);
        row.target = Target::VerifiedKey(key);
        let digest = format!("sha256:{}", "a".repeat(64));
        row.stamp.identity = format!("{digest}|missing");
        assert!(row.evidence().contains("文件已缺失"));
        row.stamp.identity = format!("{digest}|{digest}");
        let detail = row.evidence();
        assert!(detail.contains("文件标识"));
        assert!(!detail.contains(&digest));
        assert!(!detail.contains("文件已缺失"));
        row.stamp.identity = digest;
        assert!(!row.evidence().contains("文件标识"));
    }

    #[test]
    fn grouped_references_never_promote_display_text_or_echo_its_contents() {
        let mut finding = Finding {
            reference: None,
            source: fixture("Harbor Mail", "", "", None, true).source,
            app: "Harbor Mail".into(),
            kind: Kind::Task,
            address: "secret-task".into(),
            additional: vec!["secret-2".into(), "secret-3".into()],
            reason: "可隔离\nsecret-argument".into(),
            protected: true,
        };
        let detail = finding.evidence();
        assert!(detail.starts_with("自动保护") && detail.contains("3 处引用"));
        assert!(detail.contains("当前账户（HKCU）"));
        assert!(detail.contains("所有操作"));
        assert!(!detail.contains("可隔离") && !detail.contains("secret"));
        finding.kind = Kind::Preferences;
        finding.protected = false;
        finding.additional.clear();
        assert!(finding.evidence().starts_with("只读线索"));
        assert!(!finding.evidence().contains("处引用"));
        assert!(finding.evidence().contains("整个键"));
    }
}
