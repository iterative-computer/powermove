-- What 0012 does, again: a database that already had the later migrations when 0012 came skips it, since only newer ones
-- are applied. Where 0012 ran, this does nothing.
ALTER TABLE "publishers" ADD COLUMN IF NOT EXISTS "name" text;--> statement-breakpoint
ALTER TABLE "publishers" ADD COLUMN IF NOT EXISTS "bio" text;--> statement-breakpoint
ALTER TABLE "publishers" ADD COLUMN IF NOT EXISTS "link" text;--> statement-breakpoint
ALTER TABLE "publishers" ADD COLUMN IF NOT EXISTS "avatar_key" text;--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "publishers_avatar_key_idx" ON "publishers" USING btree ("avatar_key");
