CREATE TABLE folders (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),

    owner_id UUID NOT NULL REFERENCES users(id),

    parent_id UUID,

    name TEXT NOT NULL,

    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),

    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),

    CONSTRAINT folders_id_owner_unique UNIQUE (id, owner_id),

    CONSTRAINT folders_parent_same_owner_fk
        FOREIGN KEY (parent_id, owner_id)
        REFERENCES folders (id, owner_id)
        ON DELETE CASCADE,

    CONSTRAINT folders_not_own_parent
        CHECK (parent_id IS DISTINCT FROM id),

    CONSTRAINT folders_sibling_name_unique
        UNIQUE NULLS NOT DISTINCT (owner_id, parent_id, name)
);