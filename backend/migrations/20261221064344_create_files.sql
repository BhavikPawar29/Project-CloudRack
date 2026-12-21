CREATE TABLE files (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),

    owner_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE, 

    folder_id UUID,

    name TEXT NOT NULL,

    object_key TEXT NOT NULL UNIQUE,

    size_bytes BIGINT NOT NULL,

    content_type TEXT NOT NULL,

    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),


    CONSTRAINT files_folder_same_owner_fk
        FOREIGN KEY (folder_id, owner_id)
        REFERENCES folders(id, owner_id)
        ON DELETE CASCADE,

    CONSTRAINT files_nonnegative_size
        CHECK (size_bytes >= 0),

    CONSTRAINT files_nonempty_name
        CHECK (length(trim(name)) > 0),

    CONSTRAINT files_nonempty_object_key
        CHECK (length(trim(object_key)) > 0)
);