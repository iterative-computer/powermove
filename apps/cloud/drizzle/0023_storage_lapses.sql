CREATE TABLE "storage_lapses" (
	"workspace_id" uuid NOT NULL,
	"part" text NOT NULL,
	"since" timestamp with time zone NOT NULL,
	"due_at" timestamp with time zone NOT NULL,
	"limit_bytes" bigint NOT NULL,
	"disputed" boolean NOT NULL,
	"seen_at" timestamp with time zone NOT NULL,
	"told" integer DEFAULT 0 NOT NULL,
	"first_told_at" timestamp with time zone,
	"told_at" timestamp with time zone,
	CONSTRAINT "storage_lapses_workspace_id_part_pk" PRIMARY KEY("workspace_id","part")
);
--> statement-breakpoint
CREATE TABLE "storage_removals" (
	"workspace_id" uuid NOT NULL,
	"sha256" text NOT NULL,
	"size" bigint NOT NULL,
	"planned_at" timestamp with time zone DEFAULT now() NOT NULL,
	"done_at" timestamp with time zone,
	"held_since" timestamp with time zone,
	"confirmed_at" timestamp with time zone,
	CONSTRAINT "storage_removals_workspace_id_sha256_pk" PRIMARY KEY("workspace_id","sha256")
);
--> statement-breakpoint
ALTER TABLE "storage_lapses" ADD CONSTRAINT "storage_lapses_workspace_id_workspaces_id_fk" FOREIGN KEY ("workspace_id") REFERENCES "public"."workspaces"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "storage_removals" ADD CONSTRAINT "storage_removals_workspace_id_workspaces_id_fk" FOREIGN KEY ("workspace_id") REFERENCES "public"."workspaces"("id") ON DELETE cascade ON UPDATE no action;