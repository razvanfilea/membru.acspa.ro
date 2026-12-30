DROP VIEW user_details_with_role;
ALTER TABLE users
    DROP COLUMN manual_mp;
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
       ur.monthly_fee
FROM users u
         JOIN user_roles ur ON u.role_id = ur.id
WHERE u.is_deleted = false;

DROP TABLE amatur_players;

ALTER TABLE alternative_days
    DROP COLUMN tournament_format;
