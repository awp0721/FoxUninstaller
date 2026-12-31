//! The exclusion list is owned by this window. Nothing is written to disk.
use super::*;
use cleanup::{KeepPath, PathPolicy};

pub(super) const KEEP_NOTICE: &str =
    "本次保留仅影响卸载狐的隔离操作。厂商卸载器仍可能删除文件，请先备份重要数据。";

impl Ui {
    pub(super) fn scan_rows(
        &self,
        scan: &cleanup::Scan,
        mode: cleanup::Mode,
    ) -> (Vec<review::Row>, usize) {
        use review::Mark;
        let keep = self.keep.borrow();
        let mut selectable = 0;
        // Candidate rows retain their indices. Shared paths are always appended
        // as display-only information and have no corresponding Candidate.
        let mut rows: Vec<_> = scan
            .items
            .iter()
            .map(|c| {
                let path = c.keep_path();
                let mut row = if let Some(p) = path.as_ref()
                    && let Some(reason) = keep.protecting(p)
                {
                    let mut detail = c.detail();
                    if keep.exact(p).is_none() {
                        detail.push_str(&format!("\n与保留路径重叠　{}", reason.address()));
                    }
                    review::Row::info(c.title(), detail).marked(Mark::Kept)
                } else if mode == cleanup::Mode::Preview && path.is_none() {
                    review::Row::info(c.title(), c.detail()).marked(Mark::Reference)
                } else {
                    selectable += 1;
                    review::Row::choice(c.title(), c.review_detail(), false).marked(
                        if c.deep_match() {
                            Mark::Verified
                        } else if c.direct() {
                            Mark::Direct
                        } else {
                            Mark::Check
                        },
                    )
                };
                row.detail.push_str(&format!("\n{}", c.evidence()));
                if let Some(reason) = scan.installation_basis(c) {
                    row.detail.push_str(&format!("\n安装档案　{reason}"));
                }
                if let Some(reason) = scan.retired_basis(c) {
                    row.detail.push_str(&format!("\n卸载前核对　{reason}"));
                }
                if let Some(change) = scan.analysis.as_ref().and_then(|a| a.candidate_tag(c)) {
                    row.title = format!("{}   ·   {}", change.label(), row.title);
                }
                row
            })
            .collect();
        rows.extend(scan.shared.iter().map(|(name, shared)| {
            review::Row::info(
                format!("路径重叠   ·   {}", comparison::field(name)),
                format!("{}\n{}\n归属冲突　其他软件也登记了重叠路径。此处仅提示冲突，未确认目录是否仍存在。", shared.path, shared.reason),
            )
            .marked(Mark::Protect)
        }));
        rows.extend(scan.deep.findings.iter().map(|finding| {
            let mut title = format!(
                "{}   ·   {}",
                finding.kind.label(),
                comparison::field(&finding.app)
            );
            let mut detail = if finding.kind.program_setting() {
                format!("{}\n{}", finding.reason, finding.address)
            } else {
                format!("{}\n{}", finding.address, finding.reason)
            };
            let tag = |address: &str| {
                scan.analysis
                    .as_ref()
                    .and_then(|a| a.tag(&finding.source, address))
            };
            if let Some(change) = tag(&finding.address) {
                let label = if finding.additional.iter().all(|p| tag(p) == Some(change)) {
                    change.label()
                } else {
                    detail.push_str(&format!("\n首处引用　{}", change.label()));
                    "逐处核对"
                };
                title = format!("{label}   ·   {title}");
            }
            detail.push_str(&format!("\n{}", finding.evidence()));
            if !finding.additional.is_empty() {
                title.push_str(&format!("   ·   {} 处引用", 1 + finding.additional.len()));
                detail.push_str("\n其他引用位置");
                for (index, address) in finding.additional.iter().enumerate() {
                    let change = tag(address)
                        .map(|c| format!("{}　", c.label()))
                        .unwrap_or_default();
                    detail.push_str(&format!("\n第 {} 处　{change}{address}", index + 2));
                }
            }
            review::Row::info(title, detail).marked(if finding.protected {
                Mark::Protect
            } else {
                Mark::Reference
            })
        }));
        (rows, selectable)
    }

    pub(super) fn keep_button_state(&self) -> (&'static str, bool, bool) {
        match self.selected_policy() {
            Some(PathPolicy::CanKeep(path)) => {
                let keep = self.keep.borrow();
                if keep.exact(&path).is_some() {
                    ("取消保留", true, true)
                } else if keep.protects(&path) {
                    ("随路径保留", true, false)
                } else {
                    ("清理时保留", false, true)
                }
            }
            Some(PathPolicy::Shared) => ("自动跳过", false, false),
            _ => ("仅供查看", false, false),
        }
    }

    pub(super) fn update_keep_button(&self) {
        let button = self.button(KEEP_PATH);
        let (label, _, enabled) = self.keep_button_state();
        unsafe {
            SetWindowTextW(button, wide(label).as_ptr());
            EnableWindow(button, enabled as i32);
        }
        invalidate(button);
    }

    fn keep_changed(&self) {
        let count = self.keep.borrow().paths().len();
        if self.sidebar.has_preview() && !self.sidebar.list.get().is_null() {
            self.path_selected();
            invalidate(self.sidebar.list.get());
        }
        self.note(if count == 0 {
            "本次保留清单已清空".into()
        } else {
            format!("本次保留 {count} 项，仅影响卸载狐的隔离操作")
        });
    }

    pub(super) fn toggle_keep(&self) {
        let Some(PathPolicy::CanKeep(path)) = self.selected_policy() else {
            return;
        };
        let mut keep = self.keep.borrow_mut();
        if let Some(index) = keep.exact(&path) {
            keep.remove(index);
        } else if !keep.protects(&path) {
            keep.add(path);
        } else {
            return;
        }
        drop(keep);
        self.keep_changed();
    }

    pub(super) fn add_kept(&self, paths: impl Iterator<Item = KeepPath>) {
        let mut keep = self.keep.borrow_mut();
        for path in paths {
            keep.add(path);
        }
        drop(keep);
        self.keep_changed();
    }

    pub(super) fn manage_kept(&self) {
        let rows: Vec<_> = self
            .keep
            .borrow()
            .paths()
            .iter()
            .map(|p| review::Row::choice("清理时保留".into(), p.address(), false))
            .collect();
        if rows.is_empty() {
            native::notice(
                self.hwnd,
                "本次保留清单为空",
                "在路径预览中选择目录或软件设置，点击「清理时保留」。也可通过「卸载预检」一次添加多项。退出卸载狐后清单自动清空。",
                false,
            );
            return;
        }
        if let Some(choice) = self.review(
            "本次保留清单",
            "卸载狐跳过这些路径及其上下级。退出程序后清单清空。勾选后可解除保留，不会删除文件或设置。",
            rows, Some("解除所选保留"), false,
        ) {
            let mut keep = self.keep.borrow_mut();
            // The dialog returns checked indices in ascending display order.
            for index in choice.indices.into_iter().rev() {
                keep.remove(index);
            }
            drop(keep);
            self.keep_changed();
        }
    }

    // Do not depend on a sidebar result: the user may have collapsed it or
    // clicked Uninstall before its debounce timer fired.
    pub(super) fn uninstall_overlaps(&self, entries: &[Entry]) -> Vec<Vec<cleanup::SharedPath>> {
        let model = self.model.borrow();
        cleanup::overlaps(entries, model.items.iter().map(|i| &i.data))
    }

    pub(super) fn caution(&self, shared: &[cleanup::SharedPath]) -> String {
        let mut text = String::new();
        if self.access.elevated {
            text.push_str("\n\n卸载狐当前具有管理员权限。请核实下方卸载程序的来源，它也可能以管理员身份运行。");
        }
        for path in shared {
            text.push_str(&format!("\n\n路径重叠　{}\n{}", path.reason, path.path));
        }
        if !shared.is_empty() {
            text.push_str("\n卸载狐会跳过重叠目录。请核对厂商卸载器的操作。");
        }
        if !self.keep.borrow().paths().is_empty() {
            text.push_str("\n\n");
            text.push_str(KEEP_NOTICE);
        }
        text
    }
}
