//! mtgsig 加签能力封装。
//!
//! 本地加签实现（`crates/meituan-signer`）属于私有模块，不随源码仓库分发。
//! 本 crate 在构建期探测它是否存在，并对上层提供统一接口：
//!
//! - 存在：`is_available()` 为 `true`，`sign()` 在本进程内完成加签；
//! - 不存在：`is_available()` 为 `false`，`sign()` 返回可读的降级提示，
//!   上层据此改用远程签名服务（`--signer-url`）或跳过加签。

#[cfg(has_local_signer)]
#[path = "../../meituan-signer/src/lib.rs"]
mod imp;

#[cfg(has_local_signer)]
pub use imp::{SignRequest, sign};

/// 本地加签能力是否随本次构建提供。
pub const fn is_available() -> bool {
    cfg!(has_local_signer)
}

#[cfg(not(has_local_signer))]
mod fallback {
    use anyhow::{Result, bail};
    use std::path::Path;

    /// 与本地实现保持一致的入参结构，便于上层无感切换。
    pub struct SignRequest<'a> {
        pub method: &'a str,
        pub url: &'a str,
        pub headers: &'a [(&'a str, &'a str)],
        pub body: &'a str,
        pub cookie: &'a str,
        pub user_agent: &'a str,
        pub referer: &'a str,
    }

    pub fn sign(_script_path: &Path, _request: &SignRequest<'_>) -> Result<String> {
        bail!(
            "本地 mtgsig 加签模块未随本次构建提供（该模块为私有组件，不随源码分发）。\
             请改用以下任一方式：1) 使用官方发布包；2) 加 --signer-url 指向签名服务；\
             3) 仅调用无需加签的接口。"
        )
    }
}

#[cfg(not(has_local_signer))]
pub use fallback::{SignRequest, sign};
