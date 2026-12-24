CREATE TYPE "public"."media_state" AS ENUM('stored', 'drive', 'removed');--> statement-breakpoint
CREATE TYPE "public"."push_role" AS ENUM('owner', 'member', 'guest');--> statement-breakpoint
CREATE TYPE "public"."upload_kind" AS ENUM('media', 'object');--> statement-breakpoint
CREATE TABLE "extension_blocks" (
	"workspace_id" uuid NOT NULL,
	"id" text NOT NULL,
	"tree" text NOT NULL,
	"by" text,
	"at" timestamp with time zone DEFAULT now() NOT NULL,
	CONSTRAINT "extension_blocks_workspace_id_id_tree_pk" PRIMARY KEY("workspace_id","id","tree")
);
--> statement-breakpoint
CREATE TABLE "extension_commits" (
	"workspace_id" uuid NOT NULL,
	"id" text NOT NULL,
	"sha" text NOT NULL,
	"tree" text NOT NULL,
	"seq" bigserial NOT NULL,
	"by" text,
	"role" "push_role" NOT NULL,
	"at" timestamp with time zone DEFAULT now() NOT NULL,
	"retired_at" timestamp with time zone,
	CONSTRAINT "extension_commits_workspace_id_id_sha_pk" PRIMARY KEY("workspace_id","id","sha")
);
--> statement-breakpoint
CREATE TABLE "guest_content" (
	"workspace_id" uuid NOT NULL,
	"sha" text NOT NULL,
	"guest" text,
	"at" timestamp with time zone DEFAULT now() NOT NULL,
	"accepted_at" timestamp with time zone,
	CONSTRAINT "guest_content_workspace_id_sha_pk" PRIMARY KEY("workspace_id","sha")
);
--> statement-breakpoint
CREATE TABLE "media_blobs" (
	"sha256" text PRIMARY KEY NOT NULL,
	"key" text NOT NULL,
	"size" bigint NOT NULL,
	"ready" boolean DEFAULT false NOT NULL,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL,
	"last_seen_at" timestamp with time zone DEFAULT now() NOT NULL,
	CONSTRAINT "media_blobs_key_unique" UNIQUE("key")
);
--> statement-breakpoint
CREATE TABLE "object_links" (
	"sha" text PRIMARY KEY NOT NULL,
	"tree" text,
	"parents" text[] DEFAULT '{}' NOT NULL,
	"folders" text[] DEFAULT '{}' NOT NULL,
	"files" text[] DEFAULT '{}' NOT NULL,
	"media" text[] DEFAULT '{}' NOT NULL,
	"facts" jsonb
);
--> statement-breakpoint
CREATE TABLE "project_commits" (
	"project_id" uuid NOT NULL,
	"sha" text NOT NULL,
	"seq" bigserial NOT NULL,
	"by" text,
	"role" "push_role" NOT NULL,
	"at" timestamp with time zone DEFAULT now() NOT NULL,
	"retired_at" timestamp with time zone,
	CONSTRAINT "project_commits_project_id_sha_pk" PRIMARY KEY("project_id","sha")
);
--> statement-breakpoint
CREATE TABLE "project_extensions" (
	"project_id" uuid NOT NULL,
	"id" text NOT NULL,
	"extension_id" text NOT NULL,
	"used" boolean NOT NULL,
	"guests" boolean DEFAULT false NOT NULL,
	"guest_commit" text,
	CONSTRAINT "project_extensions_project_id_id_pk" PRIMARY KEY("project_id","id")
);
--> statement-breakpoint
CREATE TABLE "project_media" (
	"project_id" uuid NOT NULL,
	"sha256" text NOT NULL,
	"size" bigint NOT NULL,
	"state" "media_state" NOT NULL,
	"by" text,
	"role" "push_role" NOT NULL,
	"at" timestamp with time zone DEFAULT now() NOT NULL,
	"leased_until" timestamp with time zone,
	CONSTRAINT "project_media_project_id_sha256_pk" PRIMARY KEY("project_id","sha256")
);
--> statement-breakpoint
CREATE TABLE "project_objects" (
	"project_id" uuid NOT NULL,
	"sha" text NOT NULL,
	"leased_until" timestamp with time zone,
	CONSTRAINT "project_objects_project_id_sha_pk" PRIMARY KEY("project_id","sha")
);
--> statement-breakpoint
CREATE TABLE "project_refs" (
	"project_id" uuid PRIMARY KEY NOT NULL,
	"commit" text NOT NULL,
	"guest_commit" text
);
--> statement-breakpoint
CREATE TABLE "project_versions" (
	"project_id" uuid NOT NULL,
	"id" text NOT NULL,
	"tree" text NOT NULL,
	"held" boolean NOT NULL,
	"base" text,
	"by" text,
	"role" "push_role" NOT NULL,
	"at" timestamp with time zone DEFAULT now() NOT NULL,
	"guest_mark" boolean DEFAULT false NOT NULL,
	"guest" text,
	"guest_at" timestamp with time zone,
	"accepted_by" text,
	"accepted_at" timestamp with time zone,
	CONSTRAINT "project_versions_project_id_id_tree_pk" PRIMARY KEY("project_id","id","tree")
);
--> statement-breakpoint
CREATE TABLE "upload_parts" (
	"upload_id" uuid NOT NULL,
	"part" integer NOT NULL,
	"etag" text NOT NULL,
	CONSTRAINT "upload_parts_upload_id_part_pk" PRIMARY KEY("upload_id","part")
);
--> statement-breakpoint
CREATE TABLE "uploads" (
	"id" uuid PRIMARY KEY DEFAULT gen_random_uuid() NOT NULL,
	"project_id" uuid NOT NULL,
	"workspace_id" uuid NOT NULL,
	"user_id" text,
	"by_guest" boolean NOT NULL,
	"kind" "upload_kind" NOT NULL,
	"sha" text NOT NULL,
	"size" bigint NOT NULL,
	"part_bytes" integer NOT NULL,
	"key" text NOT NULL,
	"multipart_id" text NOT NULL,
	"whole" boolean DEFAULT false NOT NULL,
	"checked" bigint DEFAULT 0 NOT NULL,
	"hash" text,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL,
	"expires_at" timestamp with time zone NOT NULL
);
--> statement-breakpoint
CREATE TABLE "workspace_extensions" (
	"workspace_id" uuid NOT NULL,
	"id" text NOT NULL,
	"extension_id" text NOT NULL,
	"commit" text NOT NULL,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL,
	CONSTRAINT "workspace_extensions_workspace_id_id_pk" PRIMARY KEY("workspace_id","id"),
	CONSTRAINT "workspace_extensions_one_per_id" UNIQUE("workspace_id","extension_id")
);
--> statement-breakpoint
CREATE TABLE "workspace_media" (
	"workspace_id" uuid NOT NULL,
	"sha256" text NOT NULL,
	"size" bigint NOT NULL,
	"added_by" text,
	"by_guest" boolean DEFAULT false NOT NULL,
	"leased_until" timestamp with time zone,
	"removed_at" timestamp with time zone,
	CONSTRAINT "workspace_media_workspace_id_sha256_pk" PRIMARY KEY("workspace_id","sha256")
);
--> statement-breakpoint
CREATE TABLE "workspace_objects" (
	"workspace_id" uuid NOT NULL,
	"sha" text NOT NULL,
	"size" integer NOT NULL,
	"added_by" text,
	"by_guest" boolean DEFAULT false NOT NULL,
	"leased_until" timestamp with time zone,
	"dropped_at" timestamp with time zone,
	CONSTRAINT "workspace_objects_workspace_id_sha_pk" PRIMARY KEY("workspace_id","sha")
);
--> statement-breakpoint
ALTER TABLE "extension_blocks" ADD CONSTRAINT "extension_blocks_workspace_id_workspaces_id_fk" FOREIGN KEY ("workspace_id") REFERENCES "public"."workspaces"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "extension_blocks" ADD CONSTRAINT "extension_blocks_by_user_id_fk" FOREIGN KEY ("by") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "extension_commits" ADD CONSTRAINT "extension_commits_workspace_id_workspaces_id_fk" FOREIGN KEY ("workspace_id") REFERENCES "public"."workspaces"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "extension_commits" ADD CONSTRAINT "extension_commits_by_user_id_fk" FOREIGN KEY ("by") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "guest_content" ADD CONSTRAINT "guest_content_workspace_id_workspaces_id_fk" FOREIGN KEY ("workspace_id") REFERENCES "public"."workspaces"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "guest_content" ADD CONSTRAINT "guest_content_guest_user_id_fk" FOREIGN KEY ("guest") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "object_links" ADD CONSTRAINT "object_links_sha_objects_sha_fk" FOREIGN KEY ("sha") REFERENCES "public"."objects"("sha") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "project_commits" ADD CONSTRAINT "project_commits_project_id_projects_id_fk" FOREIGN KEY ("project_id") REFERENCES "public"."projects"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "project_commits" ADD CONSTRAINT "project_commits_by_user_id_fk" FOREIGN KEY ("by") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "project_extensions" ADD CONSTRAINT "project_extensions_project_id_projects_id_fk" FOREIGN KEY ("project_id") REFERENCES "public"."projects"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "project_media" ADD CONSTRAINT "project_media_project_id_projects_id_fk" FOREIGN KEY ("project_id") REFERENCES "public"."projects"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "project_media" ADD CONSTRAINT "project_media_by_user_id_fk" FOREIGN KEY ("by") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "project_objects" ADD CONSTRAINT "project_objects_project_id_projects_id_fk" FOREIGN KEY ("project_id") REFERENCES "public"."projects"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "project_objects" ADD CONSTRAINT "project_objects_sha_objects_sha_fk" FOREIGN KEY ("sha") REFERENCES "public"."objects"("sha") ON DELETE no action ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "project_refs" ADD CONSTRAINT "project_refs_project_id_projects_id_fk" FOREIGN KEY ("project_id") REFERENCES "public"."projects"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "project_versions" ADD CONSTRAINT "project_versions_project_id_projects_id_fk" FOREIGN KEY ("project_id") REFERENCES "public"."projects"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "project_versions" ADD CONSTRAINT "project_versions_by_user_id_fk" FOREIGN KEY ("by") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "project_versions" ADD CONSTRAINT "project_versions_guest_user_id_fk" FOREIGN KEY ("guest") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "project_versions" ADD CONSTRAINT "project_versions_accepted_by_user_id_fk" FOREIGN KEY ("accepted_by") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "upload_parts" ADD CONSTRAINT "upload_parts_upload_id_uploads_id_fk" FOREIGN KEY ("upload_id") REFERENCES "public"."uploads"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "uploads" ADD CONSTRAINT "uploads_project_id_projects_id_fk" FOREIGN KEY ("project_id") REFERENCES "public"."projects"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "uploads" ADD CONSTRAINT "uploads_workspace_id_workspaces_id_fk" FOREIGN KEY ("workspace_id") REFERENCES "public"."workspaces"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "uploads" ADD CONSTRAINT "uploads_user_id_user_id_fk" FOREIGN KEY ("user_id") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "workspace_extensions" ADD CONSTRAINT "workspace_extensions_workspace_id_workspaces_id_fk" FOREIGN KEY ("workspace_id") REFERENCES "public"."workspaces"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "workspace_media" ADD CONSTRAINT "workspace_media_workspace_id_workspaces_id_fk" FOREIGN KEY ("workspace_id") REFERENCES "public"."workspaces"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "workspace_media" ADD CONSTRAINT "workspace_media_sha256_media_blobs_sha256_fk" FOREIGN KEY ("sha256") REFERENCES "public"."media_blobs"("sha256") ON DELETE no action ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "workspace_media" ADD CONSTRAINT "workspace_media_added_by_user_id_fk" FOREIGN KEY ("added_by") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "workspace_objects" ADD CONSTRAINT "workspace_objects_workspace_id_workspaces_id_fk" FOREIGN KEY ("workspace_id") REFERENCES "public"."workspaces"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "workspace_objects" ADD CONSTRAINT "workspace_objects_sha_objects_sha_fk" FOREIGN KEY ("sha") REFERENCES "public"."objects"("sha") ON DELETE no action ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "workspace_objects" ADD CONSTRAINT "workspace_objects_added_by_user_id_fk" FOREIGN KEY ("added_by") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
CREATE INDEX "extension_commits_seq_idx" ON "extension_commits" USING btree ("workspace_id","id","seq");--> statement-breakpoint
CREATE INDEX "project_commits_seq_idx" ON "project_commits" USING btree ("project_id","seq");--> statement-breakpoint
CREATE INDEX "project_media_sha_idx" ON "project_media" USING btree ("sha256");--> statement-breakpoint
CREATE INDEX "project_objects_sha_idx" ON "project_objects" USING btree ("sha");--> statement-breakpoint
CREATE INDEX "project_objects_leased_idx" ON "project_objects" USING btree ("leased_until") WHERE "project_objects"."leased_until" is not null;--> statement-breakpoint
CREATE UNIQUE INDEX "uploads_one_each" ON "uploads" USING btree ("project_id","user_id","kind","sha");--> statement-breakpoint
CREATE INDEX "uploads_workspace_idx" ON "uploads" USING btree ("workspace_id");--> statement-breakpoint
CREATE INDEX "uploads_expires_idx" ON "uploads" USING btree ("expires_at");--> statement-breakpoint
CREATE INDEX "workspace_media_sha_idx" ON "workspace_media" USING btree ("sha256");--> statement-breakpoint
CREATE INDEX "workspace_objects_sha_idx" ON "workspace_objects" USING btree ("sha");--> statement-breakpoint
CREATE INDEX "workspace_objects_leased_idx" ON "workspace_objects" USING btree ("leased_until") WHERE "workspace_objects"."leased_until" is not null;--> statement-breakpoint
CREATE INDEX "workspace_objects_dropped_idx" ON "workspace_objects" USING btree ("dropped_at") WHERE "workspace_objects"."dropped_at" is not null;