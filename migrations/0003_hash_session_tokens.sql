-- Sessions now store SHA-256(cookie token), not the token itself. Old rows
-- hold raw tokens that no longer match, so clear them: everyone logs in once.
DELETE FROM sessions;
