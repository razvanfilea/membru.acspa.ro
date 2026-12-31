-- The trigger is on the users table, so it isn't dropped together with the tournament tables
DROP TRIGGER anonymize_deleted_tournament_player;
DROP TABLE tournament_matches;
DROP TABLE tournament_players;
DROP TABLE tournament_draws;
