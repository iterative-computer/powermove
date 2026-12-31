ALTER TYPE "public"."upload_kind" ADD VALUE 'review';--> statement-breakpoint
CREATE TABLE "review_answers" (
	"review_id" uuid NOT NULL,
	"video_id" uuid NOT NULL,
	"visitor_id" uuid NOT NULL,
	"answer" text NOT NULL,
	"at" timestamp with time zone DEFAULT now() NOT NULL,
	CONSTRAINT "review_answers_review_id_video_id_visitor_id_pk" PRIMARY KEY("review_id","video_id","visitor_id")
);
--> statement-breakpoint
CREATE TABLE "review_done" (
	"review_id" uuid NOT NULL,
	"video_id" uuid NOT NULL,
	"note_id" uuid NOT NULL,
	CONSTRAINT "review_done_review_id_video_id_note_id_pk" PRIMARY KEY("review_id","video_id","note_id")
);
--> statement-breakpoint
CREATE TABLE "review_files" (
	"id" uuid PRIMARY KEY DEFAULT gen_random_uuid() NOT NULL,
	"review_id" uuid,
	"kind" text NOT NULL,
	"key" text NOT NULL,
	"sha256" text,
	"size" bigint NOT NULL,
	"by" text,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL,
	"leased_until" timestamp with time zone,
	"taken_at" timestamp with time zone,
	CONSTRAINT "review_files_key_unique" UNIQUE("key")
);
--> statement-breakpoint
CREATE TABLE "review_notes" (
	"review_id" uuid NOT NULL,
	"id" uuid NOT NULL,
	"video_id" uuid NOT NULL,
	"visitor_id" uuid NOT NULL,
	"frame" bigint,
	"text" text NOT NULL,
	"ink" jsonb NOT NULL,
	"at" timestamp with time zone DEFAULT now() NOT NULL,
	"edited_at" timestamp with time zone,
	"state" text DEFAULT 'open' NOT NULL,
	"seen_by" text,
	"seen_at" timestamp with time zone,
	"seen_commit" text,
	"still_id" uuid,
	CONSTRAINT "review_notes_review_id_id_pk" PRIMARY KEY("review_id","id")
);
--> statement-breakpoint
CREATE TABLE "review_replies" (
	"review_id" uuid NOT NULL,
	"id" uuid NOT NULL,
	"note_id" uuid NOT NULL,
	"visitor_id" uuid NOT NULL,
	"text" text NOT NULL,
	"at" timestamp with time zone DEFAULT now() NOT NULL,
	CONSTRAINT "review_replies_review_id_id_pk" PRIMARY KEY("review_id","id")
);
--> statement-breakpoint
CREATE TABLE "review_reports" (
	"id" uuid PRIMARY KEY DEFAULT gen_random_uuid() NOT NULL,
	"workspace_id" uuid NOT NULL,
	"review_id" uuid,
	"title" text NOT NULL,
	"reason" text NOT NULL,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
CREATE TABLE "review_videos" (
	"review_id" uuid NOT NULL,
	"id" uuid NOT NULL,
	"number" integer NOT NULL,
	"state" text DEFAULT 'making' NOT NULL,
	"commit" text,
	"comp" text NOT NULL,
	"range_start" bigint NOT NULL,
	"range_end" bigint NOT NULL,
	"width" integer NOT NULL,
	"height" integer NOT NULL,
	"rate_num" bigint NOT NULL,
	"rate_den" bigint NOT NULL,
	"frames" bigint NOT NULL,
	"audio" boolean NOT NULL,
	"by" text,
	"at" timestamp with time zone DEFAULT now() NOT NULL,
	"ready_at" timestamp with time zone,
	"file_id" uuid,
	"poster_id" uuid,
	"strip_id" uuid,
	"strip" jsonb,
	"played" boolean DEFAULT false NOT NULL,
	CONSTRAINT "review_videos_review_id_id_pk" PRIMARY KEY("review_id","id"),
	CONSTRAINT "review_videos_number" UNIQUE("review_id","number")
);
--> statement-breakpoint
CREATE TABLE "review_visitors" (
	"id" uuid PRIMARY KEY DEFAULT gen_random_uuid() NOT NULL,
	"review_id" uuid NOT NULL,
	"token_hash" text NOT NULL,
	"name" text NOT NULL,
	"face" text NOT NULL,
	"colour" text NOT NULL,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL,
	CONSTRAINT "review_visitors_token" UNIQUE("review_id","token_hash")
);
--> statement-breakpoint
CREATE TABLE "reviews" (
	"id" uuid PRIMARY KEY NOT NULL,
	"workspace_id" uuid NOT NULL,
	"project_id" uuid,
	"document_id" text NOT NULL,
	"comp" text NOT NULL,
	"client" text NOT NULL,
	"title" text NOT NULL,
	"by" text,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL,
	"secret_hash" text NOT NULL,
	"secret_locked" text NOT NULL,
	"password" text,
	"download" boolean NOT NULL,
	"comments" boolean DEFAULT true NOT NULL,
	"ends_at" timestamp with time zone,
	"off_at" timestamp with time zone,
	"suspended_at" timestamp with time zone,
	"ended_at" timestamp with time zone,
	"round_since" timestamp with time zone,
	"round_last" timestamp with time zone,
	CONSTRAINT "reviews_secret_hash_unique" UNIQUE("secret_hash")
);
--> statement-breakpoint
DROP INDEX "uploads_one_each";--> statement-breakpoint
ALTER TABLE "uploads" ADD COLUMN "review_id" uuid;--> statement-breakpoint
ALTER TABLE "review_answers" ADD CONSTRAINT "review_answers_visitor_id_review_visitors_id_fk" FOREIGN KEY ("visitor_id") REFERENCES "public"."review_visitors"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "review_answers" ADD CONSTRAINT "review_answers_review_id_video_id_review_videos_review_id_id_fk" FOREIGN KEY ("review_id","video_id") REFERENCES "public"."review_videos"("review_id","id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "review_done" ADD CONSTRAINT "review_done_review_id_video_id_review_videos_review_id_id_fk" FOREIGN KEY ("review_id","video_id") REFERENCES "public"."review_videos"("review_id","id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "review_done" ADD CONSTRAINT "review_done_review_id_note_id_review_notes_review_id_id_fk" FOREIGN KEY ("review_id","note_id") REFERENCES "public"."review_notes"("review_id","id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "review_files" ADD CONSTRAINT "review_files_review_id_reviews_id_fk" FOREIGN KEY ("review_id") REFERENCES "public"."reviews"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "review_files" ADD CONSTRAINT "review_files_by_user_id_fk" FOREIGN KEY ("by") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "review_notes" ADD CONSTRAINT "review_notes_visitor_id_review_visitors_id_fk" FOREIGN KEY ("visitor_id") REFERENCES "public"."review_visitors"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "review_notes" ADD CONSTRAINT "review_notes_seen_by_user_id_fk" FOREIGN KEY ("seen_by") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "review_notes" ADD CONSTRAINT "review_notes_still_id_review_files_id_fk" FOREIGN KEY ("still_id") REFERENCES "public"."review_files"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "review_notes" ADD CONSTRAINT "review_notes_review_id_video_id_review_videos_review_id_id_fk" FOREIGN KEY ("review_id","video_id") REFERENCES "public"."review_videos"("review_id","id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "review_replies" ADD CONSTRAINT "review_replies_visitor_id_review_visitors_id_fk" FOREIGN KEY ("visitor_id") REFERENCES "public"."review_visitors"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "review_replies" ADD CONSTRAINT "review_replies_review_id_note_id_review_notes_review_id_id_fk" FOREIGN KEY ("review_id","note_id") REFERENCES "public"."review_notes"("review_id","id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "review_reports" ADD CONSTRAINT "review_reports_workspace_id_workspaces_id_fk" FOREIGN KEY ("workspace_id") REFERENCES "public"."workspaces"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "review_reports" ADD CONSTRAINT "review_reports_review_id_reviews_id_fk" FOREIGN KEY ("review_id") REFERENCES "public"."reviews"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "review_videos" ADD CONSTRAINT "review_videos_review_id_reviews_id_fk" FOREIGN KEY ("review_id") REFERENCES "public"."reviews"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "review_videos" ADD CONSTRAINT "review_videos_by_user_id_fk" FOREIGN KEY ("by") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "review_videos" ADD CONSTRAINT "review_videos_file_id_review_files_id_fk" FOREIGN KEY ("file_id") REFERENCES "public"."review_files"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "review_videos" ADD CONSTRAINT "review_videos_poster_id_review_files_id_fk" FOREIGN KEY ("poster_id") REFERENCES "public"."review_files"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "review_videos" ADD CONSTRAINT "review_videos_strip_id_review_files_id_fk" FOREIGN KEY ("strip_id") REFERENCES "public"."review_files"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "review_visitors" ADD CONSTRAINT "review_visitors_review_id_reviews_id_fk" FOREIGN KEY ("review_id") REFERENCES "public"."reviews"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "reviews" ADD CONSTRAINT "reviews_workspace_id_workspaces_id_fk" FOREIGN KEY ("workspace_id") REFERENCES "public"."workspaces"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "reviews" ADD CONSTRAINT "reviews_project_id_projects_id_fk" FOREIGN KEY ("project_id") REFERENCES "public"."projects"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "reviews" ADD CONSTRAINT "reviews_by_user_id_fk" FOREIGN KEY ("by") REFERENCES "public"."user"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
CREATE INDEX "review_files_review_idx" ON "review_files" USING btree ("review_id");--> statement-breakpoint
CREATE INDEX "review_replies_note_idx" ON "review_replies" USING btree ("review_id","note_id");--> statement-breakpoint
CREATE INDEX "review_reports_created_idx" ON "review_reports" USING btree ("created_at");--> statement-breakpoint
CREATE INDEX "reviews_workspace_idx" ON "reviews" USING btree ("workspace_id");--> statement-breakpoint
CREATE INDEX "reviews_project_idx" ON "reviews" USING btree ("project_id");--> statement-breakpoint
CREATE INDEX "reviews_document_idx" ON "reviews" USING btree ("document_id");--> statement-breakpoint
ALTER TABLE "uploads" ADD CONSTRAINT "uploads_review_id_reviews_id_fk" FOREIGN KEY ("review_id") REFERENCES "public"."reviews"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
CREATE UNIQUE INDEX "uploads_one_each" ON "uploads" USING btree (coalesce("review_id", "project_id", "workspace_id"),"user_id","kind","sha");