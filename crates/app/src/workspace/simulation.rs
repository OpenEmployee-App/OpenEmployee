//! Private fixture storage. Never enumerate the host root or recursively
//! delete a directory. Only a disk opened and identified here is disposable.
use super::{VmAction, WorkspaceTransition};
use anyhow::{Context, Result, ensure};
use rustix::fs::{self, AtFlags, CWD, Dir, Mode, OFlags, ResolveFlags};
use rustix::io::Errno;
use std::{
    fs::File,
    io::{Read, Write},
    os::unix::fs::MetadataExt,
    path::Path,
};
use uuid::Uuid;

const DISK: &str = "simulation.disk";
const POWER: &str = "powered";
const RETIRED: &str = "disposal.receipt";

fn directory(root: &Path, seat: Uuid, create: bool, legacy: bool) -> Result<(File, bool)> {
    if create {
        std::fs::create_dir_all(root)?;
    }
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    let clean = ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS;
    let parent = fs::openat2(CWD, root, flags, Mode::empty(), clean)?;
    let name = seat.simple().to_string();
    let fresh = if create {
        match fs::mkdirat(&parent, &name, Mode::RWXU) {
            Ok(()) => true,
            Err(Errno::EXIST) => false,
            Err(err) => return Err(err.into()),
        }
    } else {
        false
    };
    let dir: File = fs::openat2(
        &parent,
        &name,
        flags,
        Mode::empty(),
        clean | ResolveFlags::BENEATH | ResolveFlags::NO_XDEV,
    )?
    .into();
    let meta = dir.metadata()?;
    let forbidden = if legacy { 0o002 } else { 0o077 };
    ensure!(
        meta.uid() == rustix::process::geteuid().as_raw() && meta.mode() & forbidden == 0,
        "unmanaged simulator directory"
    );
    Ok((dir, fresh))
}

fn open(dir: &File, name: &str, create: bool) -> Result<File> {
    let access = if create {
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL
    } else {
        OFlags::RDONLY
    };
    let mode = if create {
        Mode::RUSR | Mode::WUSR
    } else {
        Mode::empty()
    };
    let file: File = fs::openat2(
        dir,
        name,
        access | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        mode,
        ResolveFlags::NO_SYMLINKS
            | ResolveFlags::NO_MAGICLINKS
            | ResolveFlags::BENEATH
            | ResolveFlags::NO_XDEV,
    )?
    .into();
    let meta = file.metadata()?;
    let forbidden = if name == POWER { 0o002 } else { 0o077 };
    ensure!(
        meta.is_file()
            && meta.nlink() == 1
            && meta.uid() == rustix::process::geteuid().as_raw()
            && meta.mode() & forbidden == 0,
        "unmanaged simulator file"
    );
    Ok(file)
}

fn create(dir: &File, name: &str, contents: &str) -> Result<()> {
    let mut file = open(dir, name, true)?;
    file.write_all(contents.as_bytes())?;
    file.sync_all()?;
    dir.sync_all()?;
    Ok(())
}

fn verify(dir: &File, name: &str, expected: &str) -> Result<File> {
    let mut file = open(dir, name, false)?;
    let mut bytes = vec![0; expected.len()];
    file.read_exact(&mut bytes)?;
    ensure!(
        bytes == expected.as_bytes()
            && (name == DISK || file.metadata()?.len() == expected.len() as u64),
        "unexpected simulator identity"
    );
    Ok(file)
}

fn unlink(dir: &File, name: &str, file: &File) -> Result<()> {
    let current = fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)?;
    let meta = file.metadata()?;
    ensure!(
        meta.dev() == current.st_dev && meta.ino() == current.st_ino && current.st_nlink == 1,
        "simulator file changed"
    );
    fs::unlinkat(dir, name, AtFlags::empty())?;
    dir.sync_all()?;
    Ok(())
}

fn header(seat: Uuid, disk: Uuid) -> String {
    format!("OpenEmployee simulation v1 {seat} {disk}\n")
}

fn present(dir: &File, name: &str) -> Result<bool> {
    match fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(_) => Ok(true),
        Err(Errno::NOENT) => Ok(false),
        Err(err) => Err(err.into()),
    }
}

pub(super) fn transition(root: &Path, step: &WorkspaceTransition) -> Result<bool> {
    let starting = step.action == VmAction::Start;
    let (dir, fresh) = match directory(root, step.seat_id, starting, step.simulation_disk.is_none())
    {
        // A reservation may have been canceled before the first start.
        Err(error) if !starting && error.downcast_ref::<Errno>() == Some(&Errno::NOENT) => {
            return Ok(true);
        }
        other => other?,
    };
    if let Some(id) = step.simulation_disk {
        let owner = header(step.seat_id, id);
        if fresh {
            create(&dir, DISK, &owner)?;
        }
        verify(&dir, DISK, &owner)?;
    } else {
        // A pre-0178 simulation can finish its ordinary power transitions.
        // It cannot acquire a disk identity or touch a managed workspace.
        ensure!(!present(&dir, DISK)?, "unrecognized simulator disk");
    }
    ensure!(!present(&dir, RETIRED)?, "simulation disk retired");
    match (starting, present(&dir, POWER)?) {
        (true, false) => create(&dir, POWER, &step.generation.to_string())?,
        (true, true) => {
            verify(&dir, POWER, &step.generation.to_string())?;
        }
        (false, true) => {
            let prior = step.generation.checked_sub(1).context("unknown start")?;
            let running = verify(&dir, POWER, &prior.to_string())?;
            unlink(&dir, POWER, &running)?;
        }
        (false, false) => {}
    }
    Ok(true)
}

pub(super) fn dispose(root: &Path, seat: Uuid, disk: Uuid, archive: Uuid) -> Result<()> {
    let (dir, _) = directory(root, seat, false, false)?;
    // A power marker, a legacy checkpoint or any other entry is a reason
    // to stop. The controller does not try to classify arbitrary contents.
    for entry in Dir::read_from(&dir)? {
        let entry = entry?;
        ensure!(
            matches!(entry.file_name().to_str(), Ok("." | ".." | DISK | RETIRED)),
            "workspace requires manual review"
        );
    }
    let owner = header(seat, disk);
    let receipt = format!("{owner}Retired {archive}\n");
    let recorded = present(&dir, RETIRED)?;
    if recorded {
        verify(&dir, RETIRED, &receipt)?;
    }
    if !present(&dir, DISK)? {
        // Missing files alone cannot prove that the right disk was removed.
        ensure!(recorded, "no simulator disposal receipt");
        dir.sync_all()?;
        return Ok(());
    }
    let file = verify(&dir, DISK, &owner)?;
    // Sync the exact retirement proof first. A restart can finish an
    // interrupted unlink or confirm it after a lost database commit.
    if !recorded {
        create(&dir, RETIRED, &receipt)?;
    }
    unlink(&dir, DISK, &file)?;
    ensure!(
        !present(&dir, DISK)? && !present(&dir, POWER)?,
        "simulator removal incomplete"
    );
    Ok(())
}
