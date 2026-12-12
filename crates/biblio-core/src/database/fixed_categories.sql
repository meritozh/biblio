-- Migration 13: one category per built-in kind.
--
-- Categories and schemas are defined in code from now on: the library has
-- exactly one category for each of novel, comic and galgame, keyed by
-- `categories.schema_slug`. This migration folds every existing category
-- into the category of its kind without touching any file on disk:
-- `files.path` already carries the folder each file lives in.

-- 1. Resolve each category's kind. A custom schema resolves through its
--    pipeline template, the composition its imports ran through.
UPDATE categories SET schema_slug = CASE
    WHEN lower(trim(schema_slug)) IN ('novel', 'comic', 'galgame') THEN lower(trim(schema_slug))
    ELSE COALESCE(
        (SELECT s.pipeline_template FROM schemas s
          WHERE s.id = lower(trim(categories.schema_slug))
            AND s.pipeline_template IN ('novel', 'comic', 'galgame')),
        'novel')
END;

-- 2. Keep the oldest category of each kind and move the files of the
--    others into it before deleting them (deleting first would null
--    `files.category_id` through ON DELETE SET NULL).
UPDATE files SET category_id = (
    SELECT MIN(k.id) FROM categories k
     WHERE k.schema_slug = (SELECT c.schema_slug FROM categories c WHERE c.id = files.category_id))
 WHERE category_id IS NOT NULL;
DELETE FROM categories WHERE id NOT IN (SELECT MIN(id) FROM categories GROUP BY schema_slug);

-- 3. Add the categories a library does not have yet.
INSERT INTO categories (name, schema_slug, folder_name)
SELECT CASE WHEN EXISTS (SELECT 1 FROM categories c WHERE c.name = k.label)
            THEN k.label || ' (' || k.slug || ')' ELSE k.label END,
       k.slug, k.slug
  FROM (SELECT 'Novel' AS label, 'novel' AS slug, 0 AS ord
        UNION ALL SELECT 'Comic', 'comic', 1
        UNION ALL SELECT 'Galgame', 'galgame', 2) k
 WHERE NOT EXISTS (SELECT 1 FROM categories c WHERE c.schema_slug = k.slug)
 ORDER BY k.ord;

DROP INDEX IF EXISTS idx_categories_schema_slug;
CREATE UNIQUE INDEX idx_categories_schema_slug ON categories(schema_slug);

-- 4. Prompts written for a custom schema move to its template's kind,
--    inactive so each step keeps a single active prompt.
UPDATE prompts SET is_default = 0, schema_slug = COALESCE(
        (SELECT s.pipeline_template FROM schemas s
          WHERE s.id = lower(trim(prompts.schema_slug))
            AND s.pipeline_template IN ('novel', 'comic', 'galgame')),
        'novel')
 WHERE schema_slug IS NOT NULL
   AND lower(trim(schema_slug)) NOT IN ('novel', 'comic', 'galgame');

-- 5. The per-category "Open with" override is gone: files open in the
--    built-in readers or the system's default app.
UPDATE categories
   SET view_config = NULLIF(json_remove(view_config, '$.open_app'), '{}')
 WHERE json_valid(view_config);
