-- Doubles are played by teams that sign up together, or by teams drawn from the ones that signed up alone
ALTER TABLE alternative_days
    ADD COLUMN tournament_format TEXT NOT NULL DEFAULT 'singles'
        CHECK (tournament_format IN ('singles', 'teams', 'drawn_teams'));

UPDATE alternative_days
SET tournament_format = iif(description LIKE '%sor_i%', 'drawn_teams', 'teams')
WHERE type = 'turneu'
  AND description LIKE '%dubl%';

-- The teams are signed up by an admin, so they would use the admin's own weekly limit
UPDATE alternative_days
SET consumes_reservation = false
WHERE type = 'turneu'
  AND tournament_format = 'teams';

-- The ranking of amateur players from amatur.ro, replaced each time a new one is published
CREATE TABLE amatur_players
(
    id     INTEGER NOT NULL PRIMARY KEY,
    name   TEXT    NOT NULL,
    town   TEXT    NOT NULL,
    county TEXT    NOT NULL,
    mp     REAL    NOT NULL
);

-- Used only for the members that aren't in the ranking
ALTER TABLE users
    ADD COLUMN manual_mp REAL;

DROP VIEW user_details_with_role;
CREATE VIEW user_details_with_role AS
SELECT u.id,
       u.email,
       u.name,
       u.nickname,
       u.phone_number,
       u.emergency_contact_phone_number,
       ur.name AS role,
       u.is_active,
       u.has_key,
       ur.admin_panel_access,
       u.member_since,
       u.birthday,
       u.received_gift,
       ur.monthly_fee,
       u.manual_mp
FROM users u
         JOIN user_roles ur ON u.role_id = ur.id
WHERE u.is_deleted = false;
