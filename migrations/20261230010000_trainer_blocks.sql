ALTER TABLE user_roles
    ADD COLUMN can_block_hours BOOLEAN NOT NULL DEFAULT FALSE CHECK (can_block_hours IN (FALSE, TRUE));

-- The trainer who blocked the hour, NULL for the restrictions added by admins
ALTER TABLE restrictions ADD COLUMN trainer_id INTEGER REFERENCES users (id);

DROP VIEW IF EXISTS users_with_role;
CREATE VIEW users_with_role AS
SELECT u.id,
       u.email,
       u.name,
       u.nickname,
       u.password_hash,
       ur.name AS role,
       u.is_active,
       ur.admin_panel_access,
       ur.can_block_hours
FROM users u
         JOIN user_roles ur ON u.role_id = ur.id
WHERE u.is_deleted = false;

-- The message contains the trainer's name
CREATE TRIGGER anonymize_deleted_trainer
    AFTER UPDATE OF is_deleted ON users
    WHEN NEW.is_deleted = TRUE
BEGIN
    DELETE FROM restrictions
    WHERE trainer_id = NEW.id
      AND (date > date('now') OR (date = date('now') AND hour >= strftime('%H', 'now')));

    UPDATE restrictions SET message = 'Antrenament' WHERE trainer_id = NEW.id;
END;
