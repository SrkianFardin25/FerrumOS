//! Capabilities, the job of Linux kernel/capability.c: root is not
//! one big switch, it is a set of named powers a task can hold or
//! drop independently. Numbers follow the Linux capability order so
//! the names mean the same thing here as in the reference.

pub const CAP_CHOWN: u64 = 1 << 0;
pub const CAP_DAC_OVERRIDE: u64 = 1 << 1;
pub const CAP_FOWNER: u64 = 1 << 3;
pub const CAP_KILL: u64 = 1 << 5;
pub const CAP_SETGID: u64 = 1 << 6;
pub const CAP_SETUID: u64 = 1 << 7;
pub const CAP_NET_BIND_SERVICE: u64 = 1 << 10;
pub const CAP_NET_ADMIN: u64 = 1 << 12;
pub const CAP_SYS_MODULE: u64 = 1 << 16;
pub const CAP_SYS_ADMIN: u64 = 1 << 21;
pub const CAP_SYS_TIME: u64 = 1 << 25;
pub const CAP_SYS_NICE: u64 = 1 << 23;

pub const ALL: u64 = CAP_CHOWN
    | CAP_DAC_OVERRIDE
    | CAP_FOWNER
    | CAP_KILL
    | CAP_SETGID
    | CAP_SETUID
    | CAP_NET_BIND_SERVICE
    | CAP_NET_ADMIN
    | CAP_SYS_MODULE
    | CAP_SYS_ADMIN
    | CAP_SYS_TIME
    | CAP_SYS_NICE;
