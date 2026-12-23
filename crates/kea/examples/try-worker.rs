//! A very small server, to try a worker by hand (see `README.md`). It shows one shell, and gives
//! it each line that you type. End it with Ctrl+C and start it again: the shell goes on.

use std::io::{Write, stdin, stdout};
use std::os::unix::net::UnixStream;
use std::thread;

use kea_protocol::frame;
use kea_protocol::hello::{Hello, MachineId, Role};
use kea_protocol::text::{Environment, Text};
use kea_protocol::worker::{
    Ask, FromWorker, Input, Place, ProgramId, Request, Size, Start, Tell, VERSIONS,
};

const SHELL: ProgramId = ProgramId(1);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let (Some(socket), Some(machine)) = (args.next(), args.next()) else {
        return Err("try-worker <socket> <machine>".into());
    };
    let mut worker = UnixStream::connect(socket)?;
    let hello = Hello {
        versions: VERSIONS,
        role: Role::Server,
        machine: MachineId::try_from(machine)?,
        build: "try-worker".into(),
    };
    worker.write_all(&hello.encode()?)?;

    let mut typing = worker.try_clone()?;
    thread::spawn(move || {
        for line in stdin().lines().map_while(Result::ok) {
            let input = Input {
                program: SHELL,
                answers: Place(0),
                bytes: format!("{line}\n").as_bytes(),
            }
            .encode();
            if input.is_ok_and(|input| typing.write_all(&input).is_err()) {
                return;
            }
        }
    });

    let (mut from, mut buffer) = (worker.try_clone()?, Vec::new());
    let mut ask = |id, ask| worker.write_all(&Request { id, ask }.encode().unwrap_or_default());
    while let Some(frame) = frame::read(&mut from, &mut buffer)? {
        match FromWorker::decode(frame)? {
            FromWorker::Tell(Tell::Programs { programs, .. }) => {
                if programs.is_empty() {
                    let (start, size) = (shell()?, size());
                    ask(1, Ask::Start { start, size })?;
                }
                let (program, from) = (SHELL, Place(0));
                ask(
                    2,
                    Ask::Watch {
                        program,
                        from,
                        window: None,
                    },
                )?;
            }
            FromWorker::Output(output) => {
                stdout().write_all(output.bytes)?;
                stdout().flush()?;
            }
            FromWorker::Tell(Tell::Ended { program, exit, .. }) => {
                println!("ended: {exit:?}");
                ask(3, Ask::Forget { program })?;
            }
            FromWorker::Refused(refused) => println!("refused: {}", refused.why),
            _ => {}
        }
    }
    Ok(())
}

fn shell() -> Result<Start, Box<dyn std::error::Error>> {
    let env = std::env::vars_os().filter(|(name, _)| name != "TERM");
    let dumb = (Text::Utf8("TERM".into()), Text::Utf8("dumb".into()));
    Ok(Start {
        program: SHELL,
        command: Text::Utf8("bash".into()),
        args: vec![Text::Utf8("--norc".into())],
        folder: std::env::current_dir()?.into_os_string().into(),
        env: Environment(
            env.map(|(k, v)| (k.into(), v.into()))
                .chain([dumb])
                .collect(),
        ),
    })
}

fn size() -> Size {
    Size {
        cols: 80.try_into().expect("not zero"),
        rows: 24.try_into().expect("not zero"),
        cell_width: 0,
        cell_height: 0,
    }
}
