// INPUT: 各功能子模块源码。
// OUTPUT: 供二进制入口与集成测试复用的公共模块 API。
// POS: crate 库根模块，统一导出 cli / config / model / git / sync / render / audit / viewmodel / tui / web / update。

pub mod audit;
pub mod cli;
pub mod config;
pub mod git;
pub mod model;
pub mod render;
pub mod sync;
pub mod tui;
pub mod update;
pub mod viewmodel;
pub mod web;
