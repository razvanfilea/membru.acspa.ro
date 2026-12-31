UPDATE locations
SET slots_start_hour = 8,
    slots_per_day    = 7
WHERE name = 'Gară';

UPDATE alternative_days
SET slots_start_hour = 7,
    slots_per_day    = 5
WHERE type = 'holiday'
  AND date >= date('now')
  AND slots_start_hour = 10
  AND slot_duration = 3
  AND slots_per_day = 4;
