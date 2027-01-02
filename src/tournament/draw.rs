const MAX_GROUPS: usize = 8;
pub const MAX_GROUP_SIZE: usize = 16;
const MAX_NAME_LEN: usize = 100;

#[derive(Debug, Clone)]
pub struct NewPlayer {
    pub name: String,
    /// Set for members, so the name is removed together with their account
    pub user_id: Option<i64>,
    /// The second player of a doubles team
    pub partner_id: Option<i64>,
}

impl NewPlayer {
    pub fn new(name: String, user_id: Option<i64>) -> Self {
        Self {
            name,
            user_id,
            partner_id: None,
        }
    }
}

/// The settings chosen by an admin, `players` are in seed order
#[derive(Debug, Clone)]
pub struct NewDraw {
    pub players: Vec<NewPlayer>,
    pub best_of: i64,
    pub groups: usize,
    /// How many go from each group to the bracket, 0 for a single group without a bracket
    pub qualifiers: usize,
    pub third_place: bool,
}

impl NewDraw {
    pub fn validate(&self) -> Result<(), String> {
        let count = self.players.len();
        if count < 2 {
            return Err("Sunt necesari cel puțin 2 participanți".to_string());
        }
        if self.groups == 0 || self.groups > MAX_GROUPS {
            return Err(format!("Alege între 1 și {MAX_GROUPS} grupe"));
        }
        if self.groups > 1 && self.qualifiers == 0 {
            return Err("Mai multe grupe trebuie urmate de tablou".to_string());
        }
        let smallest = count / self.groups;
        if smallest < 2 {
            return Err("Fiecare grupă trebuie să aibă cel puțin 2 participanți".to_string());
        }
        if count.div_ceil(self.groups) > MAX_GROUP_SIZE {
            return Err(format!(
                "O grupă poate avea cel mult {MAX_GROUP_SIZE} participanți"
            ));
        }
        if self.qualifiers > smallest {
            return Err(format!(
                "Din fiecare grupă se pot califica cel mult {smallest} participanți"
            ));
        }
        if self.groups * self.qualifiers == 1 {
            return Err("Pe tablou trebuie să ajungă cel puțin 2 participanți".to_string());
        }
        for (index, player) in self.players.iter().enumerate() {
            validate_name(
                &player.name,
                self.players[..index].iter().map(|p| p.name.as_str()),
            )?;
        }
        if ![3, 5, 7].contains(&self.best_of) {
            return Err("Numărul de seturi este invalid".to_string());
        }
        Ok(())
    }
}

pub fn validate_name<'a>(
    name: &str,
    mut others: impl Iterator<Item = &'a str>,
) -> Result<(), String> {
    if name.chars().count() > MAX_NAME_LEN {
        return Err(format!("Numele „{name}” este prea lung"));
    }
    let lowercase = name.to_lowercase();
    if others.any(|other| other.to_lowercase() == lowercase) {
        return Err(format!("„{name}” apare de două ori"));
    }
    Ok(())
}

/// The group of a player when the groups are filled back and forth: A B C C B A A B C
pub fn snake_group(index: usize, groups: usize) -> usize {
    let column = index % groups;
    if (index / groups).is_multiple_of(2) {
        column
    } else {
        groups - 1 - column
    }
}

/// The rounds of a group where everyone plays everyone, as indexes of players
pub fn round_robin(players: usize) -> Vec<Vec<(usize, usize)>> {
    let slots = players + players % 2;
    let mut order: Vec<usize> = (0..slots).collect();

    (1..slots)
        .map(|_| {
            let pairs = (0..slots / 2)
                .map(|i| (order[i], order[slots - 1 - i]))
                .filter(|&(a, b)| a < players && b < players)
                .map(|(a, b)| (a.min(b), a.max(b)))
                .collect();
            order[1..].rotate_right(1);
            pairs
        })
        .collect()
}
