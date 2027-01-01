-- Estimated tokens returned by recall_context calls (local-only, pruned with op_metrics).
ALTER TABLE op_metrics ADD COLUMN estimated_tokens_returned INTEGER;