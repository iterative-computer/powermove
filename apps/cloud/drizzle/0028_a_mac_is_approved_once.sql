ALTER TABLE "extension_commits" DROP CONSTRAINT "extension_commits_mac_library_macs_id_fk";--> statement-breakpoint
ALTER TABLE "store_lists" DROP CONSTRAINT "store_lists_mac_library_macs_id_fk";--> statement-breakpoint
-- What a Mac moved is said by its approved key, the same in every workspace, and no more by one for each.
UPDATE "extension_commits" c SET "mac" = m."person_key_id" FROM "library_macs" m WHERE m."id" = c."mac";--> statement-breakpoint
UPDATE "store_lists" l SET "mac" = m."person_key_id" FROM "library_macs" m WHERE m."id" = l."mac";--> statement-breakpoint
DROP TABLE "library_macs" CASCADE;--> statement-breakpoint
DROP INDEX "person_keys_active_unique";--> statement-breakpoint
ALTER TABLE "person_keys" ADD COLUMN "sync_key" text;--> statement-breakpoint
-- No released version made a key yet. One from before says what moved, and its Mac asks again with both of its keys.
UPDATE "person_keys" SET "sync_key" = "public_key";--> statement-breakpoint
ALTER TABLE "person_keys" ALTER COLUMN "sync_key" SET NOT NULL;--> statement-breakpoint
ALTER TABLE "extension_commits" ADD CONSTRAINT "extension_commits_mac_person_keys_id_fk" FOREIGN KEY ("mac") REFERENCES "public"."person_keys"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "store_lists" ADD CONSTRAINT "store_lists_mac_person_keys_id_fk" FOREIGN KEY ("mac") REFERENCES "public"."person_keys"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
CREATE UNIQUE INDEX "person_keys_active_unique" ON "person_keys" USING btree ("user_id","public_key","sync_key") WHERE "person_keys"."ended_at" is null;--> statement-breakpoint
-- It is on until its person turns it off, which is what is remembered.
ALTER TABLE "libraries" ADD COLUMN "off_at" timestamp with time zone;--> statement-breakpoint
UPDATE "libraries" SET "off_at" = now() WHERE "on_since" IS NULL;--> statement-breakpoint
ALTER TABLE "libraries" DROP COLUMN "on_since";