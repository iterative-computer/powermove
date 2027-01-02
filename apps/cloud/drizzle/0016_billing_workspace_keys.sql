-- alone
CREATE UNIQUE INDEX CONCURRENTLY "checkout_sessions_workspace_unique" ON "checkout_sessions" USING btree ("workspace_id");
--> statement-breakpoint
-- alone
CREATE UNIQUE INDEX CONCURRENTLY "stripe_customers_workspace_unique" ON "stripe_customers" USING btree ("workspace_id");
