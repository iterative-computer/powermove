ALTER TABLE "guest_content" ADD COLUMN "extension_id" text DEFAULT '' NOT NULL;--> statement-breakpoint
ALTER TABLE "guest_content" DROP CONSTRAINT "guest_content_workspace_id_sha_pk";--> statement-breakpoint
ALTER TABLE "guest_content" ADD CONSTRAINT "guest_content_workspace_id_sha_extension_id_pk" PRIMARY KEY("workspace_id","sha","extension_id");--> statement-breakpoint
ALTER TABLE "library_links" ADD CONSTRAINT "library_links_one_extension" UNIQUE("user_id","extension_id");
