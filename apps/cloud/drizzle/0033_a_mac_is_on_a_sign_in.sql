ALTER TABLE "person_keys" ADD COLUMN "session_id" text;--> statement-breakpoint
ALTER TABLE "person_keys" ADD CONSTRAINT "person_keys_session_id_session_id_fk" FOREIGN KEY ("session_id") REFERENCES "public"."session"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
CREATE INDEX "person_keys_session_idx" ON "person_keys" USING btree ("session_id");