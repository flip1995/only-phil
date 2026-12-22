//! Processes: names, process trees and job objects.

use std::collections::{HashMap, HashSet, VecDeque};
use std::os::windows::io::AsRawHandle;

use windows::Win32::Foundation::{CloseHandle, HANDLE, MAX_PATH};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::core::PWSTR;

/// An owned Win32 handle, closed on drop.
pub struct OwnedHandle(pub HANDLE);

// SAFETY: kernel handles may be used and closed from any thread.
unsafe impl Send for OwnedHandle {}
unsafe impl Sync for OwnedHandle {}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: we own the handle and close it exactly once.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

/// The full path of a process's executable.
pub fn process_path(pid: u32) -> Option<String> {
    // SAFETY: OpenProcess returns an owned handle that we close via OwnedHandle;
    // the buffer outlives the call and `size` holds its capacity in characters.
    unsafe {
        let handle = OwnedHandle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?);
        let mut buf = [0u16; MAX_PATH as usize * 4];
        let mut size = buf.len() as u32;
        QueryFullProcessImageNameW(
            handle.0,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut size,
        )
        .ok()?;
        Some(String::from_utf16_lossy(&buf[..size as usize]))
    }
}

/// The file name of a process's executable, e.g. `msedge.exe`.
pub fn process_name(pid: u32) -> Option<String> {
    let path = process_path(pid)?;
    Some(path.rsplit(['\\', '/']).next().unwrap_or(&path).to_owned())
}

/// `(pid, parent pid)` of every running process.
fn snapshot() -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    // SAFETY: the snapshot handle is owned and closed; PROCESSENTRY32W is
    // initialized with its size as the API requires.
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return out;
        };
        let snap = OwnedHandle(snap);
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap.0, &mut entry).is_ok() {
            loop {
                out.push((entry.th32ProcessID, entry.th32ParentProcessID));
                if Process32NextW(snap.0, &mut entry).is_err() {
                    break;
                }
            }
        }
    }
    out
}

/// `root` and all its (transitive) child processes that are still running.
pub fn process_tree(root: u32) -> Vec<u32> {
    let processes = snapshot();
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for &(pid, parent) in &processes {
        // pid 0/4 are the idle and system processes; they are nobody's child.
        if pid != parent {
            children.entry(parent).or_default().push(pid);
        }
    }
    let alive: HashSet<u32> = processes.iter().map(|p| p.0).collect();
    let mut tree = Vec::new();
    let mut queue = VecDeque::from([root]);
    let mut seen = HashSet::new();
    while let Some(pid) = queue.pop_front() {
        if !seen.insert(pid) {
            continue;
        }
        if alive.contains(&pid) {
            tree.push(pid);
        }
        if let Some(kids) = children.get(&pid) {
            queue.extend(kids.iter().copied());
        }
    }
    tree
}

/// A job object that kills all its processes when it is dropped (or when
/// only-phil exits, even if it crashes).
pub struct KillOnDropJob(OwnedHandle);

impl KillOnDropJob {
    pub fn new() -> anyhow::Result<Self> {
        // SAFETY: creates an anonymous job; the info struct is fully initialized
        // and its size is passed correctly.
        unsafe {
            let job = OwnedHandle(CreateJobObjectW(None, None)?);
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )?;
            Ok(Self(job))
        }
    }

    /// Puts a freshly spawned process (and its future children) into the job.
    pub fn assign(&self, child: &std::process::Child) -> anyhow::Result<()> {
        // SAFETY: the child's handle is valid while `child` is borrowed.
        unsafe { AssignProcessToJobObject(self.0.0, HANDLE(child.as_raw_handle()))? };
        Ok(())
    }

    /// Ends every process in the job now.
    pub fn terminate(&self) {
        // SAFETY: valid job handle owned by self.
        if let Err(e) = unsafe { TerminateJobObject(self.0.0, 0) } {
            tracing::debug!("TerminateJobObject: {e}");
        }
    }
}

/// pid → parent pid of every running process.
pub fn parents() -> HashMap<u32, u32> {
    snapshot().into_iter().collect()
}
