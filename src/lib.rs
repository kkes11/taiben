//! 台本（taiben）：声明式动作编排引擎。
//!
//! 把"操作电脑"写成可审阅、可复现、**能自证成功**的流程文件：
//!
//! ```json
//! { "pre": "等控制台就绪", "action": "输入命令并回车", "expect": "文件内容等于 Hello World" }
//! ```
//!
//! 一步 = 前置条件 + 动作 + 期望；成功 = 期望被验证，不是"跑完了"。
//!
//! 等待不是独立字段，而是"目标解析失败"的默认行为：解析不出这键该送给谁，
//! 就说明还没准备好——等，然后重试解析。

pub mod input;
pub mod pattern;
pub mod env;
pub mod deliver;
pub mod flow;
pub mod compose;
pub mod explain;
pub mod safety;
pub mod expect;
pub mod runner;
pub mod shot;
pub mod shell;
pub mod proc;
