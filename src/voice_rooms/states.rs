//! Pure voice-room state and setup decisions.

use super::repository::RoomRow;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RoomFlags {
    pub looking_for_more: bool,
    pub ask_to_join: bool,
    pub do_not_disturb: bool,
    pub nsfw: bool,
    pub high_quality: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct RoomView {
    pub flags: RoomFlags,
    owner: u64,
    locked: bool,
    user_limit: u32,
    pub bitrate_request: u32,
}

impl RoomView {
    pub fn new(row: &RoomRow, flags: RoomFlags, bitrate_request: u32) -> Self {
        Self {
            flags,
            owner: row.owner,
            locked: row.locked,
            user_limit: row.user_limit,
            bitrate_request,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StateButton {
    Looking,
    DoNotDisturb,
}

#[derive(PartialEq, Eq, Debug)]
pub enum Outcome {
    Refused(Refusal),
    Updated {
        flags: RoomFlags,
        cleared: Option<StateButton>,
        granted_bitrate: Option<u32>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    NotOwner,
}

pub fn press(_room: &RoomView, _button: StateButton, _actor: u64, _facts: PressFacts<'_>) -> Outcome {
    Outcome::Refused(Refusal::NotOwner)
}

pub struct PressFacts<'a> {
    pub deputies: &'a [u64],
    pub enabled: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room() -> RoomView {
        RoomView::new(
            &RoomRow {
                owner: 1,
                channel: 10,
                guild: 20,
                locked: false,
                user_limit: 0,
                created_at: 0,
            },
            RoomFlags::default(),
            96_000,
        )
    }

    #[test]
    fn owner_can_enable_looking() {
        assert_eq!(
            press(
                &room(),
                StateButton::Looking,
                1,
                PressFacts {
                    deputies: &[],
                    enabled: true,
                },
            ),
            Outcome::Updated {
                flags: RoomFlags {
                    looking_for_more: true,
                    ..RoomFlags::default()
                },
                cleared: None,
                granted_bitrate: None,
            }
        );
    }
}
