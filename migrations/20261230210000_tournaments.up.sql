CREATE TABLE tournament_draws
(
    date        DATE     NOT NULL PRIMARY KEY REFERENCES alternative_days (date) ON DELETE CASCADE,
    best_of     TINYINT  NOT NULL CHECK (best_of IN (3, 5, 7)),
    -- How many go from each group to the bracket, 0 when there is a single group and no bracket
    qualifiers  TINYINT  NOT NULL DEFAULT 0 CHECK (qualifiers >= 0),
    third_place BOOLEAN  NOT NULL DEFAULT FALSE CHECK (third_place IN (FALSE, TRUE)),
    created_at  DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
);

-- The ids are never reused, so a page that is still open after a new draw can't change its matches
CREATE TABLE tournament_players
(
    id         INTEGER NOT NULL PRIMARY KEY AUTOINCREMENT,
    date       DATE    NOT NULL REFERENCES tournament_draws (date) ON DELETE CASCADE,
    -- Set when a member signed up in their own name
    user_id    INTEGER REFERENCES users (id),
    -- The second player of a doubles team
    partner_id INTEGER REFERENCES users (id),
    name       TEXT    NOT NULL,
    seed       INTEGER NOT NULL,
    group_no   TINYINT NOT NULL,
    withdrawn  BOOLEAN NOT NULL DEFAULT FALSE CHECK (withdrawn IN (FALSE, TRUE)),
    -- The order chosen by an admin between players with the same wins
    tie_order  TINYINT,

    UNIQUE (date, seed)
);

CREATE TABLE tournament_matches
(
    id       INTEGER NOT NULL PRIMARY KEY AUTOINCREMENT,
    date     DATE    NOT NULL REFERENCES tournament_draws (date) ON DELETE CASCADE,
    -- Null for the bracket, where the match for the third place is next to the final
    group_no TINYINT,
    round    INTEGER NOT NULL,
    position INTEGER NOT NULL,
    player_a INTEGER REFERENCES tournament_players (id) ON DELETE CASCADE,
    player_b INTEGER REFERENCES tournament_players (id) ON DELETE CASCADE,
    score_a  TINYINT,
    score_b  TINYINT,
    -- Won without playing, the score is the one the winner is given
    walkover BOOLEAN NOT NULL DEFAULT FALSE CHECK (walkover IN (FALSE, TRUE)),
    -- The bracket of the players that didn't qualify from the groups
    bracket_b BOOLEAN NOT NULL DEFAULT FALSE CHECK (bracket_b IN (FALSE, TRUE)),

    CHECK (NOT bracket_b OR group_no IS NULL),
    CHECK ((score_a IS NULL) = (score_b IS NULL)),
    CHECK (score_a IS NULL OR (player_a IS NOT NULL AND player_b IS NOT NULL)),
    -- 0-0 is a match that wasn't played, nobody wins it
    CHECK (score_a != score_b OR score_a = 0)
);

CREATE INDEX idx_tournament_matches_date ON tournament_matches (date);
CREATE INDEX idx_tournament_players_user_id ON tournament_players (user_id);

CREATE TRIGGER anonymize_deleted_tournament_player
    AFTER UPDATE OF is_deleted ON users
    WHEN NEW.is_deleted = TRUE
BEGIN
    UPDATE tournament_players SET name = 'Deleted User' WHERE NEW.id IN (user_id, partner_id);
END;
