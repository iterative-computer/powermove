CREATE TABLE "extension_origins" (
	"workspace_id" uuid NOT NULL,
	"id" text NOT NULL,
	"tree" text NOT NULL,
	"made_from" text[] NOT NULL,
	CONSTRAINT "extension_origins_workspace_id_id_tree_pk" PRIMARY KEY("workspace_id","id","tree")
);
--> statement-breakpoint
CREATE TABLE "version_guests" (
	"project_id" uuid NOT NULL,
	"id" text NOT NULL,
	"tree" text NOT NULL,
	"guest" text,
	"at" timestamp with time zone NOT NULL,
	CONSTRAINT "version_guests_once" UNIQUE("project_id","id","tree","guest")
);
--> statement-breakpoint
ALTER TABLE "project_versions" DROP CONSTRAINT "project_versions_guest_user_id_fk";
--> statement-breakpoint
ALTER TABLE "guest_content" DROP CONSTRAINT "guest_content_workspace_id_sha_extension_id_pk";--> statement-breakpoint
ALTER TABLE "extension_blocks" ADD COLUMN "cleared" boolean DEFAULT false NOT NULL;--> statement-breakpoint
ALTER TABLE "guest_content" ADD COLUMN "seq" bigserial PRIMARY KEY NOT NULL;--> statement-breakpoint
ALTER TABLE "extension_origins" ADD CONSTRAINT "extension_origins_workspace_id_workspaces_id_fk" FOREIGN KEY ("workspace_id") REFERENCES "public"."workspaces"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "version_guests" ADD CONSTRAINT "version_guests_guest_user_id_fk" FOREIGN KEY ("guest") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "version_guests" ADD CONSTRAINT "version_guests_version_fk" FOREIGN KEY ("project_id","id","tree") REFERENCES "public"."project_versions"("project_id","id","tree") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
CREATE INDEX "extension_origins_from_idx" ON "extension_origins" USING gin ("made_from");--> statement-breakpoint
CREATE INDEX "project_versions_id_idx" ON "project_versions" USING btree ("id");--> statement-breakpoint
INSERT INTO "version_guests" SELECT "project_id", "id", "tree", "guest", "guest_at" FROM "project_versions" WHERE "guest_mark" AND "guest_at" IS NOT NULL;--> statement-breakpoint
ALTER TABLE "project_versions" DROP COLUMN "guest";--> statement-breakpoint
ALTER TABLE "project_versions" DROP COLUMN "guest_at";--> statement-breakpoint
ALTER TABLE "guest_content" ADD CONSTRAINT "guest_content_once" UNIQUE("workspace_id","sha","extension_id","guest");