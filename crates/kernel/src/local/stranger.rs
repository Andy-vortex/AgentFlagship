//! What is told of a write-back where the folder at the place of the user's is away, is another one, or cannot be told to
//! be theirs (`recognize.rs`): that nothing in it was touched, where the result is, and what they can do.

use serde_json::{Value, json};

use super::held::Held;
use super::publish::{AGAIN, AWAY, TAKE_BACK, failed, half, unfinished};
use super::recognize::Stranger;

/// Set where the user has to say first whether the folder that is there is theirs (`recognize::again`).
pub(super) const ASK_FOLDER: &str = "askFolder";

/// Not ended because the folder is away. `given_up`: its run is over, and keeps no dispatch or refresh out.
pub(super) fn unfinished_away(id: &str, left: &[String], given_up: bool) -> Value {
    let mut record = unfinished(id, "", &Held { files: left.to_vec(), ..Held::default() }, "away");
    let then = if given_up {
        format!("下次派工、刷新文件夹、写回、撤销或重启程序时，会先{TAKE_BACK}")
    } else {
        "请在恢复区点“写回文件夹”，或者重启本软件，程序会先把没做完的接着理好".to_string()
    };
    record["message"] =
        json!(format!("{AWAY}。上次写回停在了半路，现在没法收拾，程序没有动任何文件。{}文件夹回到原来的位置以后，{then}。", half(left)));
    record
}

/// [`unfinished_away`] with another folder at its place, or one that nobody can tell to be the one it was.
pub(super) fn unfinished_stranger(why: Stranger, id: &str, left: &[String], given_up: bool) -> Value {
    if why == Stranger::Away {
        return unfinished_away(id, left, given_up);
    }
    let mut record = unfinished(id, "", &Held { files: left.to_vec(), ..Held::default() }, why.key());
    let then = if given_up {
        format!("做完以后，下次派工、刷新文件夹、写回、撤销或重启程序时，会先{TAKE_BACK}")
    } else {
        "做完以后，请在恢复区点“写回文件夹”，或者重启本软件，程序会先把没做完的接着理好".to_string()
    };
    record["message"] = json!(format!(
        "{}。上次写回停在了半路，现在没法收拾，程序没有动这里的任何文件。{}{}。{then}。",
        why.words(),
        half(left),
        why.way_out()
    ));
    record[ASK_FOLDER] = json!(true);
    record
}

/// Nothing was written, because the folder is not known to be the user's.
pub(super) fn not_known(why: Stranger) -> Value {
    if why == Stranger::Away {
        return failed(format!("{AWAY}。放回去以后，{AGAIN}"));
    }
    let mut record = failed(format!(
        "{}，里面的文件一个都没有动。这一轮的成果还在程序保存的那一份里，恢复区里也还有这一轮。{}。做完以后，{AGAIN}",
        why.words(),
        why.way_out()
    ));
    record[ASK_FOLDER] = json!(true);
    record
}
