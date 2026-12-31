CREATE TYPE "public"."cloud_state" AS ENUM('preparing', 'sending', 'waiting', 'starting', 'drawing', 'checking', 'done', 'failed', 'cancelled');--> statement-breakpoint
ALTER TYPE "public"."credit_kind" ADD VALUE 'payback';--> statement-breakpoint
ALTER TYPE "public"."upload_kind" ADD VALUE 'render';--> statement-breakpoint
CREATE TABLE "cloud_attempts" (
	"render_id" uuid NOT NULL,
	"number" integer NOT NULL,
	"ordered_at" timestamp with time zone DEFAULT now() NOT NULL,
	"ends_at" timestamp with time zone NOT NULL,
	"rate" bigint NOT NULL,
	"machine_id" text,
	"ticket_hash" text NOT NULL,
	"started_at" timestamp with time zone,
	"key" text,
	"pass_hash" text,
	"seen_at" timestamp with time zone,
	"drawing_at" timestamp with time zone,
	"drawn_at" timestamp with time zone,
	"ended_at" timestamp with time zone,
	"outcome" text,
	"paid_ms" bigint DEFAULT 0 NOT NULL,
	"gone_at" timestamp with time zone,
	CONSTRAINT "cloud_attempts_render_id_number_pk" PRIMARY KEY("render_id","number"),
	CONSTRAINT "cloud_attempts_ticket_hash_unique" UNIQUE("ticket_hash"),
	CONSTRAINT "cloud_attempts_pass_hash_unique" UNIQUE("pass_hash")
);
--> statement-breakpoint
CREATE TABLE "cloud_files" (
	"id" uuid PRIMARY KEY DEFAULT gen_random_uuid() NOT NULL,
	"workspace_id" uuid NOT NULL,
	"render_id" uuid,
	"attempt" integer,
	"by" text,
	"sha256" text NOT NULL,
	"size" bigint NOT NULL,
	"key" text NOT NULL,
	"ready" boolean DEFAULT true NOT NULL,
	"at" timestamp with time zone DEFAULT now() NOT NULL,
	"leased_until" timestamp with time zone NOT NULL,
	CONSTRAINT "cloud_files_key_unique" UNIQUE("key")
);
--> statement-breakpoint
CREATE TABLE "cloud_render_files" (
	"render_id" uuid NOT NULL,
	"sha256" text NOT NULL,
	"size" bigint NOT NULL,
	"kind" text NOT NULL,
	"once" boolean NOT NULL,
	CONSTRAINT "cloud_render_files_render_id_sha256_pk" PRIMARY KEY("render_id","sha256")
);
--> statement-breakpoint
CREATE TABLE "cloud_renders" (
	"id" uuid PRIMARY KEY NOT NULL,
	"workspace_id" uuid NOT NULL,
	"project_id" uuid,
	"by" text,
	"document_id" text NOT NULL,
	"commit" text,
	"comp" text NOT NULL,
	"engine" text NOT NULL,
	"settings" jsonb NOT NULL,
	"extensions" jsonb NOT NULL,
	"off_cloud" text[] NOT NULL,
	"state" "cloud_state" DEFAULT 'preparing' NOT NULL,
	"asked_at" timestamp with time zone DEFAULT now() NOT NULL,
	"ready_at" timestamp with time zone,
	"ended_at" timestamp with time zone,
	"expires_at" timestamp with time zone NOT NULL,
	"not_before" timestamp with time zone,
	"maximum_nano" bigint NOT NULL,
	"rate" bigint NOT NULL,
	"seconds" integer NOT NULL,
	"expected" integer NOT NULL,
	"frames" bigint NOT NULL,
	"room" bigint NOT NULL,
	"manifest" text,
	"attempt" integer DEFAULT 0 NOT NULL,
	"drawn" integer DEFAULT 0 NOT NULL,
	"drawn_ms" bigint,
	"cost_nano" bigint,
	"failure" jsonb,
	"video_id" uuid,
	"broken" text,
	"broken_at" timestamp with time zone
);
--> statement-breakpoint
DROP INDEX "uploads_one_each";--> statement-breakpoint
ALTER TABLE "uploads" ADD COLUMN "render_id" uuid;--> statement-breakpoint
ALTER TABLE "uploads" ADD COLUMN "attempt" integer;--> statement-breakpoint
ALTER TABLE "workspaces" ADD COLUMN "cloud_originals" boolean DEFAULT false NOT NULL;--> statement-breakpoint
ALTER TABLE "cloud_attempts" ADD CONSTRAINT "cloud_attempts_render_id_cloud_renders_id_fk" FOREIGN KEY ("render_id") REFERENCES "public"."cloud_renders"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "cloud_files" ADD CONSTRAINT "cloud_files_workspace_id_workspaces_id_fk" FOREIGN KEY ("workspace_id") REFERENCES "public"."workspaces"("id") ON DELETE no action ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "cloud_files" ADD CONSTRAINT "cloud_files_by_user_id_fk" FOREIGN KEY ("by") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "cloud_render_files" ADD CONSTRAINT "cloud_render_files_render_id_cloud_renders_id_fk" FOREIGN KEY ("render_id") REFERENCES "public"."cloud_renders"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "cloud_renders" ADD CONSTRAINT "cloud_renders_workspace_id_workspaces_id_fk" FOREIGN KEY ("workspace_id") REFERENCES "public"."workspaces"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "cloud_renders" ADD CONSTRAINT "cloud_renders_project_id_projects_id_fk" FOREIGN KEY ("project_id") REFERENCES "public"."projects"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "cloud_renders" ADD CONSTRAINT "cloud_renders_by_user_id_fk" FOREIGN KEY ("by") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "cloud_renders" ADD CONSTRAINT "cloud_renders_video_id_cloud_files_id_fk" FOREIGN KEY ("video_id") REFERENCES "public"."cloud_files"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
CREATE INDEX "cloud_attempts_here_idx" ON "cloud_attempts" USING btree ("ordered_at") WHERE "cloud_attempts"."gone_at" is null;--> statement-breakpoint
CREATE INDEX "cloud_attempts_ended_idx" ON "cloud_attempts" USING btree ("ended_at");--> statement-breakpoint
CREATE UNIQUE INDEX "cloud_files_one_each" ON "cloud_files" USING btree (coalesce("render_id", "workspace_id"),"by","sha256") WHERE "cloud_files"."attempt" is null;--> statement-breakpoint
CREATE UNIQUE INDEX "cloud_files_one_video" ON "cloud_files" USING btree ("render_id","attempt") WHERE "cloud_files"."attempt" is not null;--> statement-breakpoint
CREATE INDEX "cloud_files_workspace_idx" ON "cloud_files" USING btree ("workspace_id");--> statement-breakpoint
CREATE INDEX "cloud_files_leased_idx" ON "cloud_files" USING btree ("leased_until");--> statement-breakpoint
CREATE INDEX "cloud_renders_workspace_idx" ON "cloud_renders" USING btree ("workspace_id","asked_at");--> statement-breakpoint
CREATE INDEX "cloud_renders_by_idx" ON "cloud_renders" USING btree ("by","asked_at");--> statement-breakpoint
CREATE INDEX "cloud_renders_open_idx" ON "cloud_renders" USING btree ("state") WHERE "cloud_renders"."ended_at" is null;--> statement-breakpoint
ALTER TABLE "uploads" ADD CONSTRAINT "uploads_render_id_cloud_renders_id_fk" FOREIGN KEY ("render_id") REFERENCES "public"."cloud_renders"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
CREATE UNIQUE INDEX "uploads_one_video" ON "uploads" USING btree ("render_id","attempt") WHERE "uploads"."attempt" is not null;--> statement-breakpoint
CREATE UNIQUE INDEX "uploads_one_each" ON "uploads" USING btree (coalesce("render_id", "review_id", "project_id", "workspace_id"),coalesce("attempt", 0),"user_id","kind","sha");