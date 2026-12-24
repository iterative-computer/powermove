CREATE TYPE "public"."media_kind" AS ENUM('original', 'proxy', 'render', 'other');--> statement-breakpoint
CREATE TYPE "public"."render_state" AS ENUM('asked', 'accepted', 'declined', 'cancelled', 'done', 'failed');--> statement-breakpoint
CREATE TABLE "libraries" (
	"workspace_id" uuid PRIMARY KEY NOT NULL,
	"on_since" timestamp with time zone,
	"store" jsonb DEFAULT '[]'::jsonb NOT NULL,
	"store_revision" integer DEFAULT 0 NOT NULL,
	"store_at" timestamp with time zone,
	"store_mac" uuid,
	"told" uuid[] DEFAULT '{}' NOT NULL
);
--> statement-breakpoint
CREATE TABLE "library_links" (
	"user_id" text NOT NULL,
	"id" text NOT NULL,
	"extension_id" text NOT NULL,
	"workspace_id" uuid NOT NULL,
	"team_id" text NOT NULL,
	"made_at" timestamp with time zone DEFAULT now() NOT NULL,
	CONSTRAINT "library_links_user_id_id_pk" PRIMARY KEY("user_id","id"),
	CONSTRAINT "library_links_one_each" UNIQUE("user_id","workspace_id","team_id")
);
--> statement-breakpoint
CREATE TABLE "library_macs" (
	"id" uuid PRIMARY KEY DEFAULT gen_random_uuid() NOT NULL,
	"user_id" text NOT NULL,
	"person_key_id" uuid NOT NULL,
	"public_key" text NOT NULL,
	"joined_at" timestamp with time zone DEFAULT now() NOT NULL,
	"ended_at" timestamp with time zone
);
--> statement-breakpoint
CREATE TABLE "render_requests" (
	"id" uuid PRIMARY KEY NOT NULL,
	"project_id" uuid NOT NULL,
	"commit" text NOT NULL,
	"comp" text NOT NULL,
	"settings" jsonb NOT NULL,
	"extensions" jsonb NOT NULL,
	"asked_by" text,
	"asked_of" text,
	"state" "render_state" DEFAULT 'asked' NOT NULL,
	"asked_at" timestamp with time zone DEFAULT now() NOT NULL,
	"expires_at" timestamp with time zone NOT NULL,
	"answered_at" timestamp with time zone,
	"ended_at" timestamp with time zone,
	"drive" text[] DEFAULT '{}' NOT NULL,
	"failure" jsonb,
	"video" text
);
--> statement-breakpoint
DROP INDEX "uploads_one_each";--> statement-breakpoint
ALTER TABLE "uploads" ALTER COLUMN "project_id" DROP NOT NULL;--> statement-breakpoint
ALTER TABLE "extension_commits" ADD COLUMN "mac" uuid;--> statement-breakpoint
ALTER TABLE "project_media" ADD COLUMN "kind" "media_kind" DEFAULT 'other' NOT NULL;--> statement-breakpoint
ALTER TABLE "workspace_extensions" ADD COLUMN "removed_at" timestamp with time zone;--> statement-breakpoint
ALTER TABLE "workspaces" ADD COLUMN "proxies_only" boolean DEFAULT false NOT NULL;--> statement-breakpoint
ALTER TABLE "libraries" ADD CONSTRAINT "libraries_workspace_id_workspaces_id_fk" FOREIGN KEY ("workspace_id") REFERENCES "public"."workspaces"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "libraries" ADD CONSTRAINT "libraries_store_mac_library_macs_id_fk" FOREIGN KEY ("store_mac") REFERENCES "public"."library_macs"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "library_links" ADD CONSTRAINT "library_links_user_id_user_id_fk" FOREIGN KEY ("user_id") REFERENCES "public"."user"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "library_links" ADD CONSTRAINT "library_links_member_fk" FOREIGN KEY ("workspace_id","user_id") REFERENCES "public"."workspace_members"("workspace_id","user_id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "library_links" ADD CONSTRAINT "library_links_line_fk" FOREIGN KEY ("workspace_id","team_id") REFERENCES "public"."workspace_extensions"("workspace_id","id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "library_macs" ADD CONSTRAINT "library_macs_user_id_user_id_fk" FOREIGN KEY ("user_id") REFERENCES "public"."user"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "library_macs" ADD CONSTRAINT "library_macs_person_key_id_person_keys_id_fk" FOREIGN KEY ("person_key_id") REFERENCES "public"."person_keys"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "render_requests" ADD CONSTRAINT "render_requests_project_id_projects_id_fk" FOREIGN KEY ("project_id") REFERENCES "public"."projects"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "render_requests" ADD CONSTRAINT "render_requests_asked_by_user_id_fk" FOREIGN KEY ("asked_by") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "render_requests" ADD CONSTRAINT "render_requests_asked_of_user_id_fk" FOREIGN KEY ("asked_of") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
CREATE UNIQUE INDEX "library_macs_active_unique" ON "library_macs" USING btree ("user_id","public_key") WHERE "library_macs"."ended_at" is null;--> statement-breakpoint
CREATE INDEX "render_requests_project_idx" ON "render_requests" USING btree ("project_id","asked_at");--> statement-breakpoint
CREATE INDEX "render_requests_video_idx" ON "render_requests" USING btree ("video") WHERE "render_requests"."video" is not null;--> statement-breakpoint
ALTER TABLE "extension_commits" ADD CONSTRAINT "extension_commits_mac_library_macs_id_fk" FOREIGN KEY ("mac") REFERENCES "public"."library_macs"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
CREATE UNIQUE INDEX "uploads_one_each" ON "uploads" USING btree (coalesce("project_id", "workspace_id"),"user_id","kind","sha");