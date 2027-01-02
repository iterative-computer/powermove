ALTER TABLE "publishers" ADD COLUMN IF NOT EXISTS "name" text;--> statement-breakpoint
ALTER TABLE "publishers" ADD COLUMN IF NOT EXISTS "bio" text;--> statement-breakpoint
ALTER TABLE "publishers" ADD COLUMN IF NOT EXISTS "link" text;--> statement-breakpoint
ALTER TABLE "publishers" ADD COLUMN IF NOT EXISTS "avatar_key" text;--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "publishers_avatar_key_idx" ON "publishers" USING btree ("avatar_key");
