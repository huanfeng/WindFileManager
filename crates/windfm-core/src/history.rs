//! 每个标签页的前进 / 后退栈。

use std::path::PathBuf;

#[derive(Clone, Debug, Default)]
pub struct History {
    back: Vec<PathBuf>,
    forward: Vec<PathBuf>,
}

const MAX: usize = 100;

impl History {
    /// 正常导航到新目录：把离开的目录压进后退栈，清空前进栈。
    pub fn visit(&mut self, leaving: PathBuf) {
        if self.back.last() != Some(&leaving) {
            self.back.push(leaving);
            if self.back.len() > MAX {
                self.back.remove(0);
            }
        }
        self.forward.clear();
    }

    /// 后退：返回要去的目录，并把当前目录压进前进栈。
    pub fn go_back(&mut self, current: PathBuf) -> Option<PathBuf> {
        let target = self.back.pop()?;
        self.forward.push(current);
        Some(target)
    }

    pub fn go_forward(&mut self, current: PathBuf) -> Option<PathBuf> {
        let target = self.forward.pop()?;
        self.back.push(current);
        Some(target)
    }

    pub fn can_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    /// 最近去过的目录（新的在前），供历史菜单。
    pub fn recent(&self) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = self.back.iter().rev().cloned().collect();
        for p in self.forward.iter().rev() {
            if !v.contains(p) {
                v.push(p.clone());
            }
        }
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 后退前进往返() {
        let mut h = History::default();
        let a = PathBuf::from("a");
        let b = PathBuf::from("b");
        let c = PathBuf::from("c");
        h.visit(a.clone()); // a -> b
        h.visit(b.clone()); // b -> c
        assert_eq!(h.go_back(c.clone()), Some(b.clone()));
        assert_eq!(h.go_back(b.clone()), Some(a.clone()));
        assert_eq!(h.go_back(a.clone()), None);
        assert_eq!(h.go_forward(a.clone()), Some(b.clone()));
        // 中途导航清空前进栈
        h.visit(b.clone());
        assert!(!h.can_forward());
        assert_eq!(h.recent(), vec![b.clone(), a.clone()]);
    }
}
