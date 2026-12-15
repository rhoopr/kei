use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::time::Duration;

pub(crate) struct Holder {
    pid: libc::pid_t,
    channel: UnixStream,
}

impl Holder {
    #[expect(
        clippy::multiple_unsafe_ops_per_block,
        reason = "post-fork child is a single syscall-only protocol with no Rust cleanup"
    )]
    pub(crate) fn fork(session: &super::Session) -> Self {
        let fd = session.state_guard.as_ref().unwrap().lock_file.as_raw_fd();
        let path = std::ffi::CString::new(format!("/proc/self/fd/{fd}")).unwrap();
        let (parent, child) = UnixStream::pair().unwrap();
        parent
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        parent
            .set_write_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        // SAFETY: after fork the child uses only open/flock/close,
        // read/write/poll and _exit with live preallocated storage.
        // It never runs Rust destructors, allocates or takes Rust locks.
        let pid = unsafe { libc::fork() };
        assert!(pid >= 0, "fork failed");
        if pid == 0 {
            let socket = child.as_raw_fd();
            // SAFETY: descriptors and NUL-terminated path were prepared
            // before fork; byte buffers and poll storage remain live.
            unsafe {
                libc::close(parent.as_raw_fd());
                let mut request = [0_u8];
                let mut child_owned = false;
                let code = loop {
                    let mut poll = libc::pollfd {
                        fd: socket,
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    if libc::poll(&raw mut poll, 1, 30_000) != 1
                        || libc::read(socket, request.as_mut_ptr().cast(), 1) != 1
                    {
                        break 1;
                    }
                    if request[0] == b'Q' {
                        break 0;
                    }
                    let probe = libc::open(path.as_ptr(), libc::O_RDWR);
                    if probe < 0 {
                        break 2;
                    }
                    let target = if request[0] == b'L' { fd } else { probe };
                    let result = libc::flock(target, libc::LOCK_EX | libc::LOCK_NB);
                    let error = *libc::__errno_location();
                    if request[0] == b'L' && result == 0 {
                        child_owned = true;
                    }
                    let response = [if result == 0 {
                        1
                    } else if error == libc::EWOULDBLOCK {
                        0
                    } else {
                        2
                    }];
                    libc::close(probe);
                    if libc::write(socket, response.as_ptr().cast(), 1) != 1 {
                        break 3;
                    }
                };
                // Another concurrent fork can inherit the parent's released
                // descriptor. Release only a lock this child acquired.
                if child_owned && libc::flock(fd, libc::LOCK_UN) != 0 {
                    libc::_exit(4);
                }
                libc::_exit(code);
            }
        }
        drop(child);
        eprintln!("synthetic session-lock holder: child={pid}, inherited_fd={fd}");
        Self {
            pid,
            channel: parent,
        }
    }

    pub(crate) fn probe(&mut self) -> bool {
        self.exchange(b'P')
    }

    pub(crate) fn lock_in_child(&mut self) {
        assert!(
            self.exchange(b'L'),
            "child must acquire inherited description"
        );
    }

    fn exchange(&mut self, request: u8) -> bool {
        self.channel.write_all(&[request]).unwrap();
        let mut response = [0];
        self.channel.read_exact(&mut response).unwrap();
        eprintln!(
            "synthetic session-lock probe: child={}, request={}, acquired={}",
            self.pid,
            char::from(request),
            response[0]
        );
        assert!(
            response[0] <= 1,
            "child flock failed without lock contention"
        );
        response == [1]
    }
}

impl Drop for Holder {
    fn drop(&mut self) {
        let _ = self.channel.write_all(b"Q");
        let mut status = 0;
        // SAFETY: pid is our unreaped child; status is writable storage.
        let mut result = unsafe { libc::waitpid(self.pid, &raw mut status, 0) };
        while result == -1
            && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
        {
            // SAFETY: retrying an interrupted wait still targets our child.
            result = unsafe { libc::waitpid(self.pid, &raw mut status, 0) };
        }
        if !std::thread::panicking() {
            assert_eq!(result, self.pid, "fork fixture must reap its child");
            assert_eq!(status, 0, "fork fixture child must exit cleanly");
        }
    }
}
