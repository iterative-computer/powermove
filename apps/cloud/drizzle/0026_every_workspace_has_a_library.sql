CREATE TABLE "store_lists" (
	"user_id" text PRIMARY KEY NOT NULL,
	"items" jsonb NOT NULL,
	"revision" integer NOT NULL,
	"at" timestamp with time zone NOT NULL,
	"mac" uuid
);
--> statement-breakpoint
ALTER TABLE "libraries" DROP CONSTRAINT "libraries_workspace_id_workspaces_id_fk";
--> statement-breakpoint
ALTER TABLE "libraries" DROP CONSTRAINT "libraries_store_mac_library_macs_id_fk";
--> statement-breakpoint
ALTER TABLE "library_macs" DROP CONSTRAINT "library_macs_user_id_user_id_fk";
--> statement-breakpoint
DROP INDEX "library_macs_active_unique";--> statement-breakpoint
-- Until now a Library was its person's, in the workspace made with their account.
ALTER TABLE "libraries" ADD COLUMN "user_id" text;--> statement-breakpoint
ALTER TABLE "library_macs" ADD COLUMN "workspace_id" uuid;--> statement-breakpoint
ALTER TABLE "library_links" ADD COLUMN "home_id" uuid;--> statement-breakpoint
UPDATE "libraries" l SET "user_id" = w."personal_of" FROM "workspaces" w WHERE w."id" = l."workspace_id";--> statement-breakpoint
DELETE FROM "libraries" WHERE "user_id" IS NULL;--> statement-breakpoint
UPDATE "library_macs" m SET "workspace_id" = w."id" FROM "workspaces" w WHERE w."personal_of" = m."user_id";--> statement-breakpoint
UPDATE "library_links" l SET "home_id" = w."id" FROM "workspaces" w WHERE w."personal_of" = l."user_id";--> statement-breakpoint
INSERT INTO "store_lists" SELECT "user_id", "store", "store_revision", coalesce("store_at", now()), "store_mac" FROM "libraries" WHERE "store_revision" > 0;--> statement-breakpoint
ALTER TABLE "libraries" DROP CONSTRAINT "libraries_pkey";--> statement-breakpoint
ALTER TABLE "libraries" ADD CONSTRAINT "libraries_workspace_id_user_id_pk" PRIMARY KEY("workspace_id","user_id");--> statement-breakpoint
ALTER TABLE "library_macs" ALTER COLUMN "workspace_id" SET NOT NULL;--> statement-breakpoint
ALTER TABLE "library_links" ALTER COLUMN "home_id" SET NOT NULL;--> statement-breakpoint
ALTER TABLE "workspace_extensions" ADD COLUMN "removed_by" text;--> statement-breakpoint
ALTER TABLE "workspace_extensions" ADD COLUMN "removed_role" "push_role";--> statement-breakpoint
UPDATE "workspace_extensions" e SET "removed_by" = w."personal_of", "removed_role" = 'owner' FROM "workspaces" w WHERE w."id" = e."workspace_id" AND e."removed_at" IS NOT NULL;--> statement-breakpoint
ALTER TABLE "store_lists" ADD CONSTRAINT "store_lists_user_id_user_id_fk" FOREIGN KEY ("user_id") REFERENCES "public"."user"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "store_lists" ADD CONSTRAINT "store_lists_mac_library_macs_id_fk" FOREIGN KEY ("mac") REFERENCES "public"."library_macs"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "libraries" ADD CONSTRAINT "libraries_member_fk" FOREIGN KEY ("workspace_id","user_id") REFERENCES "public"."workspace_members"("workspace_id","user_id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "library_links" ADD CONSTRAINT "library_links_home_fk" FOREIGN KEY ("home_id","user_id") REFERENCES "public"."workspace_members"("workspace_id","user_id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "library_macs" ADD CONSTRAINT "library_macs_member_fk" FOREIGN KEY ("workspace_id","user_id") REFERENCES "public"."workspace_members"("workspace_id","user_id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "workspace_extensions" ADD CONSTRAINT "workspace_extensions_removed_by_user_id_fk" FOREIGN KEY ("removed_by") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
CREATE UNIQUE INDEX "library_macs_active_unique" ON "library_macs" USING btree ("workspace_id","user_id","public_key") WHERE "library_macs"."ended_at" is null;--> statement-breakpoint
ALTER TABLE "libraries" DROP COLUMN "store";--> statement-breakpoint
ALTER TABLE "libraries" DROP COLUMN "store_revision";--> statement-breakpoint
ALTER TABLE "libraries" DROP COLUMN "store_at";--> statement-breakpoint
ALTER TABLE "libraries" DROP COLUMN "store_mac";