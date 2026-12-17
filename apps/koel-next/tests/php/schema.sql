CREATE TABLE public.agent_conversation_messages (
    id character varying(36) NOT NULL,
    conversation_id character varying(36) NOT NULL,
    user_id bigint,
    agent character varying(191) NOT NULL,
    role character varying(25) NOT NULL,
    content text NOT NULL,
    attachments text NOT NULL,
    tool_calls text NOT NULL,
    tool_results text NOT NULL,
    usage text NOT NULL,
    meta text NOT NULL,
    created_at timestamp(0) without time zone,
    updated_at timestamp(0) without time zone
);

CREATE TABLE public.agent_conversations (
    id character varying(36) NOT NULL,
    user_id bigint,
    title character varying(191) NOT NULL,
    created_at timestamp(0) without time zone,
    updated_at timestamp(0) without time zone
);

CREATE TABLE public.albums (
    name character varying(4064) NOT NULL,
    cover character varying(191) DEFAULT ''::character varying NOT NULL,
    created_at timestamp(0) without time zone,
    updated_at timestamp(0) without time zone,
    year smallint,
    id character varying(26) NOT NULL,
    user_id integer,
    artist_name character varying(191),
    artist_id character varying(26),
    mbid character varying(36),
    description text,
    small_cover character varying(191)
);

CREATE TABLE public.artists (
    name character varying(4064) NOT NULL,
    created_at timestamp(0) without time zone,
    updated_at timestamp(0) without time zone,
    image character varying(191),
    id character varying(26) NOT NULL,
    user_id integer,
    mbid character varying(36),
    description text
);

CREATE TABLE public.audits (
    id bigint NOT NULL,
    user_type character varying(191),
    user_id bigint,
    event character varying(191) NOT NULL,
    auditable_type character varying(191) NOT NULL,
    auditable_id character varying(191) NOT NULL,
    old_values text,
    new_values text,
    url text,
    ip_address inet,
    user_agent character varying(1023),
    tags character varying(191),
    created_at timestamp(0) without time zone,
    updated_at timestamp(0) without time zone
);

CREATE SEQUENCE public.audits_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.audits_id_seq OWNED BY public.audits.id;

CREATE TABLE public.duplicate_uploads (
    id uuid NOT NULL,
    user_id integer NOT NULL,
    existing_song_id character varying(191),
    location character varying(191) NOT NULL,
    storage character varying(191) NOT NULL,
    created_at timestamp(0) without time zone,
    updated_at timestamp(0) without time zone,
    file_name character varying(191)
);

CREATE TABLE public.embeds (
    id character varying(26) NOT NULL,
    user_id integer NOT NULL,
    embeddable_id character varying(36),
    embeddable_type character varying(191) NOT NULL,
    created_at timestamp(0) without time zone,
    updated_at timestamp(0) without time zone
);

CREATE TABLE public.encyclopedia_cache (
    key character varying(191) NOT NULL,
    value text NOT NULL,
    expiration integer NOT NULL
);

CREATE TABLE public.failed_jobs (
    id bigint NOT NULL,
    uuid character varying(191) NOT NULL,
    connection text NOT NULL,
    queue text NOT NULL,
    payload text NOT NULL,
    exception text NOT NULL,
    failed_at timestamp(0) without time zone DEFAULT CURRENT_TIMESTAMP NOT NULL
);

CREATE SEQUENCE public.failed_jobs_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.failed_jobs_id_seq OWNED BY public.failed_jobs.id;

CREATE TABLE public.favorites (
    id bigint NOT NULL,
    user_id integer NOT NULL,
    favoriteable_id character varying(36) NOT NULL,
    favoriteable_type character varying(191) DEFAULT 'playable'::character varying NOT NULL,
    created_at timestamp(0) without time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    "position" integer DEFAULT 0 NOT NULL
);

CREATE SEQUENCE public.favorites_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.favorites_id_seq OWNED BY public.favorites.id;

CREATE TABLE public.folders (
    id character varying(36) NOT NULL,
    parent_id character varying(36),
    path text NOT NULL,
    hash character varying(32)
);

CREATE TABLE public.genre_song (
    id bigint NOT NULL,
    song_id character varying(36) NOT NULL,
    genre_id bigint NOT NULL
);

CREATE SEQUENCE public.genre_song_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.genre_song_id_seq OWNED BY public.genre_song.id;

CREATE TABLE public.genres (
    id bigint NOT NULL,
    public_id character varying(26) NOT NULL,
    name character varying(191) NOT NULL
);

CREATE SEQUENCE public.genres_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.genres_id_seq OWNED BY public.genres.id;

CREATE TABLE public.hidden_songs (
    id bigint NOT NULL,
    user_id integer NOT NULL,
    song_id character varying(36) NOT NULL,
    created_at timestamp(0) without time zone,
    updated_at timestamp(0) without time zone
);

CREATE SEQUENCE public.hidden_songs_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.hidden_songs_id_seq OWNED BY public.hidden_songs.id;

CREATE TABLE public.interactions (
    id bigint NOT NULL,
    user_id integer NOT NULL,
    song_id character varying(36) NOT NULL,
    play_count integer DEFAULT 0 NOT NULL,
    created_at timestamp(0) without time zone,
    updated_at timestamp(0) without time zone,
    last_played_at timestamp(0) without time zone
);

CREATE SEQUENCE public.interactions_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.interactions_id_seq OWNED BY public.interactions.id;

CREATE TABLE public.jobs (
    id bigint NOT NULL,
    queue character varying(191) NOT NULL,
    payload text NOT NULL,
    attempts smallint NOT NULL,
    reserved_at integer,
    available_at integer NOT NULL,
    created_at integer NOT NULL
);

CREATE SEQUENCE public.jobs_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.jobs_id_seq OWNED BY public.jobs.id;

CREATE TABLE public.licenses (
    id bigint NOT NULL,
    key text NOT NULL,
    hash character varying(191),
    instance text,
    meta text,
    expires_at timestamp(0) without time zone,
    created_at timestamp(0) without time zone,
    updated_at timestamp(0) without time zone
);

CREATE SEQUENCE public.licenses_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.licenses_id_seq OWNED BY public.licenses.id;

CREATE TABLE public.model_has_permissions (
    permission_id bigint NOT NULL,
    model_type character varying(191) NOT NULL,
    model_id bigint NOT NULL
);

CREATE TABLE public.model_has_roles (
    role_id bigint NOT NULL,
    model_type character varying(191) NOT NULL,
    model_id integer NOT NULL
);

CREATE TABLE public.settings (
    id bigint NOT NULL,
    organization_id character varying(26),
    key character varying(191) NOT NULL,
    value text NOT NULL
);

CREATE SEQUENCE public.organization_scoped_settings_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.organization_scoped_settings_id_seq OWNED BY public.settings.id;

CREATE TABLE public.organizations (
    id character varying(26) NOT NULL,
    name character varying(191) NOT NULL,
    slug character varying(191),
    created_at timestamp(0) without time zone,
    updated_at timestamp(0) without time zone,
    owner_id integer
);

CREATE TABLE public.passkeys (
    id bigint NOT NULL,
    user_id integer NOT NULL,
    name character varying(191) NOT NULL,
    credential_id character varying(191) NOT NULL,
    credential json NOT NULL,
    last_used_at timestamp(0) without time zone,
    created_at timestamp(0) without time zone,
    updated_at timestamp(0) without time zone
);

CREATE SEQUENCE public.passkeys_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.passkeys_id_seq OWNED BY public.passkeys.id;

CREATE TABLE public.password_resets (
    email character varying(191) NOT NULL,
    token character varying(191) NOT NULL,
    created_at timestamp(0) without time zone NOT NULL
);

CREATE TABLE public.permissions (
    id bigint NOT NULL,
    name character varying(191) NOT NULL,
    guard_name character varying(191) NOT NULL,
    created_at timestamp(0) without time zone,
    updated_at timestamp(0) without time zone
);

CREATE SEQUENCE public.permissions_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.permissions_id_seq OWNED BY public.permissions.id;

CREATE TABLE public.personal_access_tokens (
    id bigint NOT NULL,
    tokenable_type character varying(191) NOT NULL,
    tokenable_id bigint NOT NULL,
    name character varying(191) NOT NULL,
    token character varying(64) NOT NULL,
    abilities text,
    last_used_at timestamp(0) without time zone,
    created_at timestamp(0) without time zone,
    updated_at timestamp(0) without time zone,
    expires_at timestamp(0) without time zone
);

CREATE SEQUENCE public.personal_access_tokens_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.personal_access_tokens_id_seq OWNED BY public.personal_access_tokens.id;

CREATE TABLE public.playlist_collaboration_tokens (
    id bigint NOT NULL,
    playlist_id character varying(36) NOT NULL,
    token character varying(36) NOT NULL,
    created_at timestamp(0) without time zone,
    updated_at timestamp(0) without time zone
);

CREATE SEQUENCE public.playlist_collaboration_tokens_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.playlist_collaboration_tokens_id_seq OWNED BY public.playlist_collaboration_tokens.id;

CREATE TABLE public.playlist_user (
    id bigint NOT NULL,
    user_id integer NOT NULL,
    playlist_id character varying(36) NOT NULL,
    created_at timestamp(0) without time zone,
    updated_at timestamp(0) without time zone,
    role character varying(191) DEFAULT 'collaborator'::character varying NOT NULL,
    "position" integer DEFAULT 0 NOT NULL
);

CREATE SEQUENCE public.playlist_collaborators_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.playlist_collaborators_id_seq OWNED BY public.playlist_user.id;

CREATE TABLE public.playlist_folders (
    id character varying(36) NOT NULL,
    name character varying(191) NOT NULL,
    user_id integer NOT NULL,
    created_at timestamp(0) without time zone,
    updated_at timestamp(0) without time zone,
    parent_id character varying(36)
);

CREATE TABLE public.playlist_playlist_folder (
    folder_id character varying(36) NOT NULL,
    playlist_id character varying(36) NOT NULL
);

CREATE TABLE public.playlist_song (
    id integer NOT NULL,
    playlist_id character varying(36) NOT NULL,
    song_id character varying(36) NOT NULL,
    user_id integer NOT NULL,
    created_at timestamp(0) without time zone,
    updated_at timestamp(0) without time zone,
    "position" integer DEFAULT 0 NOT NULL
);

CREATE SEQUENCE public.playlist_song_id_seq
    AS integer
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.playlist_song_id_seq OWNED BY public.playlist_song.id;

CREATE TABLE public.playlists (
    id character varying(36) NOT NULL,
    name character varying(4064) NOT NULL,
    created_at timestamp(0) without time zone,
    updated_at timestamp(0) without time zone,
    rules text,
    cover character varying(191),
    description text DEFAULT ''::text NOT NULL,
    smart_limit integer,
    smart_limit_unit character varying(16),
    smart_order character varying(32)
);

CREATE SEQUENCE public.playlists_id_seq
    AS integer
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.playlists_id_seq OWNED BY public.playlists.id;

CREATE TABLE public.plays (
    id bigint NOT NULL,
    user_id integer NOT NULL,
    song_id character varying(36) NOT NULL,
    played_at timestamp(0) without time zone NOT NULL
);

CREATE SEQUENCE public.plays_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.plays_id_seq OWNED BY public.plays.id;

CREATE TABLE public.podcast_user (
    id bigint NOT NULL,
    user_id integer NOT NULL,
    podcast_id character varying(36) NOT NULL,
    state text,
    created_at timestamp(0) without time zone,
    updated_at timestamp(0) without time zone
);

CREATE SEQUENCE public.podcast_user_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.podcast_user_id_seq OWNED BY public.podcast_user.id;

CREATE TABLE public.podcasts (
    id character varying(36) NOT NULL,
    url character varying(191) NOT NULL,
    link character varying(191) NOT NULL,
    title text NOT NULL,
    image text NOT NULL,
    author character varying(191),
    description text NOT NULL,
    categories text NOT NULL,
    explicit boolean NOT NULL,
    language character varying(191) NOT NULL,
    metadata text NOT NULL,
    added_by integer,
    last_synced_at timestamp(0) without time zone NOT NULL,
    created_at timestamp(0) without time zone,
    updated_at timestamp(0) without time zone
);

COMMENT ON COLUMN public.podcasts.url IS 'The URL to the podcast feed';

COMMENT ON COLUMN public.podcasts.link IS 'The link to the podcast website';

CREATE TABLE public.queue_states (
    id integer NOT NULL,
    user_id integer NOT NULL,
    song_ids text NOT NULL,
    current_song_id character varying(36),
    playback_position integer DEFAULT 0 NOT NULL,
    created_at timestamp(0) without time zone,
    updated_at timestamp(0) without time zone,
    changed_by character varying(191)
);

CREATE SEQUENCE public.queue_states_id_seq
    AS integer
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.queue_states_id_seq OWNED BY public.queue_states.id;

CREATE TABLE public.radio_stations (
    id character varying(26) NOT NULL,
    user_id integer NOT NULL,
    name character varying(191) NOT NULL,
    url character varying(191) NOT NULL,
    logo character varying(191),
    description text,
    is_public boolean DEFAULT false NOT NULL,
    created_at timestamp(0) without time zone,
    updated_at timestamp(0) without time zone,
    homepage_url character varying(191)
);

CREATE TABLE public.ratings (
    id bigint NOT NULL,
    user_id integer NOT NULL,
    rateable_id character varying(36) NOT NULL,
    rateable_type character varying(191) NOT NULL,
    rating smallint NOT NULL,
    created_at timestamp(0) without time zone,
    updated_at timestamp(0) without time zone
);

CREATE SEQUENCE public.ratings_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.ratings_id_seq OWNED BY public.ratings.id;

CREATE TABLE public.role_has_permissions (
    permission_id bigint NOT NULL,
    role_id bigint NOT NULL
);

CREATE TABLE public.roles (
    id bigint NOT NULL,
    name character varying(191) NOT NULL,
    guard_name character varying(191) NOT NULL,
    created_at timestamp(0) without time zone,
    updated_at timestamp(0) without time zone
);

CREATE SEQUENCE public.roles_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.roles_id_seq OWNED BY public.roles.id;

CREATE TABLE public.scanned_files (
    id bigint NOT NULL,
    scan_id character varying(36) NOT NULL,
    path text NOT NULL,
    path_hash character varying(32) NOT NULL,
    type character varying(16) NOT NULL,
    error text,
    created_at timestamp(0) without time zone
);

CREATE SEQUENCE public.scanned_files_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.scanned_files_id_seq OWNED BY public.scanned_files.id;

CREATE TABLE public.song_analyses (
    song_id character varying(191) NOT NULL,
    loudness double precision NOT NULL,
    true_peak double precision NOT NULL,
    waveform json NOT NULL,
    created_at timestamp(0) without time zone,
    updated_at timestamp(0) without time zone
);

CREATE TABLE public.songs (
    id character varying(36) NOT NULL,
    title character varying(4064) NOT NULL,
    length double precision NOT NULL,
    lyrics text NOT NULL,
    path text NOT NULL,
    mtime integer NOT NULL,
    created_at timestamp(0) without time zone,
    updated_at timestamp(0) without time zone,
    track integer,
    disc integer DEFAULT 1 NOT NULL,
    year integer,
    owner_id integer,
    is_public boolean DEFAULT false NOT NULL,
    storage character varying(191),
    podcast_id character varying(36),
    episode_guid character varying(191),
    episode_metadata text,
    folder_id character varying(36),
    mime_type character varying(191),
    artist_name character varying(191),
    album_name character varying(191),
    artist_id character varying(26),
    album_id character varying(26),
    hash character varying(191),
    file_size bigint,
    mbid character varying(36),
    path_hash character varying(32),
    track_label character varying(8),
    title_sort character varying(191) DEFAULT ''::character varying NOT NULL
);

CREATE TABLE public.themes (
    id character varying(26) NOT NULL,
    user_id integer NOT NULL,
    name character varying(191) NOT NULL,
    thumbnail character varying(191),
    properties text NOT NULL,
    created_at timestamp(0) without time zone,
    updated_at timestamp(0) without time zone
);

CREATE TABLE public.transcodes (
    id character varying(36) NOT NULL,
    song_id character varying(191) NOT NULL,
    bit_rate integer NOT NULL,
    location text NOT NULL,
    hash character varying(32) NOT NULL,
    created_at timestamp(0) without time zone,
    updated_at timestamp(0) without time zone,
    file_size bigint,
    is_preview boolean DEFAULT false NOT NULL
);

CREATE TABLE public.users (
    id integer NOT NULL,
    name character varying(191) NOT NULL,
    email character varying(191) NOT NULL,
    password character varying(60),
    remember_token character varying(100),
    created_at timestamp(0) without time zone,
    updated_at timestamp(0) without time zone,
    preferences text,
    invitation_token character varying(36),
    invited_at timestamp(0) without time zone,
    invitation_accepted_at timestamp(0) without time zone,
    invited_by_id integer,
    avatar character varying(191),
    sso_provider character varying(191),
    sso_id character varying(191),
    public_id character varying(36),
    organization_id character varying(26) NOT NULL,
    subsonic_api_key text,
    subsonic_api_key_hash character varying(64),
    two_factor_secret text,
    two_factor_recovery_codes text,
    two_factor_confirmed_at timestamp(0) without time zone,
    deletion_requested_at timestamp(0) without time zone
);

CREATE SEQUENCE public.users_id_seq
    AS integer
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE public.users_id_seq OWNED BY public.users.id;

ALTER TABLE ONLY public.audits ALTER COLUMN id SET DEFAULT nextval('public.audits_id_seq'::regclass);

ALTER TABLE ONLY public.failed_jobs ALTER COLUMN id SET DEFAULT nextval('public.failed_jobs_id_seq'::regclass);

ALTER TABLE ONLY public.favorites ALTER COLUMN id SET DEFAULT nextval('public.favorites_id_seq'::regclass);

ALTER TABLE ONLY public.genre_song ALTER COLUMN id SET DEFAULT nextval('public.genre_song_id_seq'::regclass);

ALTER TABLE ONLY public.genres ALTER COLUMN id SET DEFAULT nextval('public.genres_id_seq'::regclass);

ALTER TABLE ONLY public.hidden_songs ALTER COLUMN id SET DEFAULT nextval('public.hidden_songs_id_seq'::regclass);

ALTER TABLE ONLY public.interactions ALTER COLUMN id SET DEFAULT nextval('public.interactions_id_seq'::regclass);

ALTER TABLE ONLY public.jobs ALTER COLUMN id SET DEFAULT nextval('public.jobs_id_seq'::regclass);

ALTER TABLE ONLY public.licenses ALTER COLUMN id SET DEFAULT nextval('public.licenses_id_seq'::regclass);

ALTER TABLE ONLY public.passkeys ALTER COLUMN id SET DEFAULT nextval('public.passkeys_id_seq'::regclass);

ALTER TABLE ONLY public.permissions ALTER COLUMN id SET DEFAULT nextval('public.permissions_id_seq'::regclass);

ALTER TABLE ONLY public.personal_access_tokens ALTER COLUMN id SET DEFAULT nextval('public.personal_access_tokens_id_seq'::regclass);

ALTER TABLE ONLY public.playlist_collaboration_tokens ALTER COLUMN id SET DEFAULT nextval('public.playlist_collaboration_tokens_id_seq'::regclass);

ALTER TABLE ONLY public.playlist_song ALTER COLUMN id SET DEFAULT nextval('public.playlist_song_id_seq'::regclass);

ALTER TABLE ONLY public.playlist_user ALTER COLUMN id SET DEFAULT nextval('public.playlist_collaborators_id_seq'::regclass);

ALTER TABLE ONLY public.plays ALTER COLUMN id SET DEFAULT nextval('public.plays_id_seq'::regclass);

ALTER TABLE ONLY public.podcast_user ALTER COLUMN id SET DEFAULT nextval('public.podcast_user_id_seq'::regclass);

ALTER TABLE ONLY public.queue_states ALTER COLUMN id SET DEFAULT nextval('public.queue_states_id_seq'::regclass);

ALTER TABLE ONLY public.ratings ALTER COLUMN id SET DEFAULT nextval('public.ratings_id_seq'::regclass);

ALTER TABLE ONLY public.roles ALTER COLUMN id SET DEFAULT nextval('public.roles_id_seq'::regclass);

ALTER TABLE ONLY public.scanned_files ALTER COLUMN id SET DEFAULT nextval('public.scanned_files_id_seq'::regclass);

ALTER TABLE ONLY public.settings ALTER COLUMN id SET DEFAULT nextval('public.organization_scoped_settings_id_seq'::regclass);

ALTER TABLE ONLY public.users ALTER COLUMN id SET DEFAULT nextval('public.users_id_seq'::regclass);

ALTER TABLE ONLY public.agent_conversation_messages
    ADD CONSTRAINT agent_conversation_messages_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.agent_conversations
    ADD CONSTRAINT agent_conversations_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.albums
    ADD CONSTRAINT albums_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.albums
    ADD CONSTRAINT albums_public_id_unique UNIQUE (id);

ALTER TABLE ONLY public.artists
    ADD CONSTRAINT artists_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.artists
    ADD CONSTRAINT artists_public_id_unique UNIQUE (id);

ALTER TABLE ONLY public.audits
    ADD CONSTRAINT audits_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.duplicate_uploads
    ADD CONSTRAINT duplicate_uploads_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.embeds
    ADD CONSTRAINT embeds_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.encyclopedia_cache
    ADD CONSTRAINT encyclopedia_cache_pkey PRIMARY KEY (key);

ALTER TABLE ONLY public.failed_jobs
    ADD CONSTRAINT failed_jobs_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.failed_jobs
    ADD CONSTRAINT failed_jobs_uuid_unique UNIQUE (uuid);

ALTER TABLE ONLY public.favorites
    ADD CONSTRAINT favorites_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.favorites
    ADD CONSTRAINT favorites_user_id_favoriteable_id_favoriteable_type_unique UNIQUE (user_id, favoriteable_id, favoriteable_type);

ALTER TABLE ONLY public.folders
    ADD CONSTRAINT folders_hash_unique UNIQUE (hash);

ALTER TABLE ONLY public.folders
    ADD CONSTRAINT folders_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.genre_song
    ADD CONSTRAINT genre_song_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.genres
    ADD CONSTRAINT genres_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.genres
    ADD CONSTRAINT genres_public_id_unique UNIQUE (public_id);

ALTER TABLE ONLY public.hidden_songs
    ADD CONSTRAINT hidden_songs_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.hidden_songs
    ADD CONSTRAINT hidden_songs_user_id_song_id_unique UNIQUE (user_id, song_id);

ALTER TABLE ONLY public.interactions
    ADD CONSTRAINT interactions_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.jobs
    ADD CONSTRAINT jobs_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.licenses
    ADD CONSTRAINT licenses_hash_unique UNIQUE (hash);

ALTER TABLE ONLY public.licenses
    ADD CONSTRAINT licenses_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.model_has_permissions
    ADD CONSTRAINT model_has_permissions_pkey PRIMARY KEY (permission_id, model_id, model_type);

ALTER TABLE ONLY public.model_has_roles
    ADD CONSTRAINT model_has_roles_pkey PRIMARY KEY (role_id, model_id, model_type);

ALTER TABLE ONLY public.settings
    ADD CONSTRAINT organization_scoped_settings_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.organizations
    ADD CONSTRAINT organizations_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.organizations
    ADD CONSTRAINT organizations_slug_unique UNIQUE (slug);

ALTER TABLE ONLY public.passkeys
    ADD CONSTRAINT passkeys_credential_id_unique UNIQUE (credential_id);

ALTER TABLE ONLY public.passkeys
    ADD CONSTRAINT passkeys_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.permissions
    ADD CONSTRAINT permissions_name_guard_name_unique UNIQUE (name, guard_name);

ALTER TABLE ONLY public.permissions
    ADD CONSTRAINT permissions_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.personal_access_tokens
    ADD CONSTRAINT personal_access_tokens_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.personal_access_tokens
    ADD CONSTRAINT personal_access_tokens_token_unique UNIQUE (token);

ALTER TABLE ONLY public.playlist_collaboration_tokens
    ADD CONSTRAINT playlist_collaboration_tokens_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.playlist_collaboration_tokens
    ADD CONSTRAINT playlist_collaboration_tokens_token_unique UNIQUE (token);

ALTER TABLE ONLY public.playlist_user
    ADD CONSTRAINT playlist_collaborators_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.playlist_folders
    ADD CONSTRAINT playlist_folders_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.playlist_playlist_folder
    ADD CONSTRAINT playlist_playlist_folder_folder_id_playlist_id_unique UNIQUE (folder_id, playlist_id);

ALTER TABLE ONLY public.playlist_song
    ADD CONSTRAINT playlist_song_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.playlists
    ADD CONSTRAINT playlists_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.plays
    ADD CONSTRAINT plays_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.podcast_user
    ADD CONSTRAINT podcast_user_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.podcasts
    ADD CONSTRAINT podcasts_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.podcasts
    ADD CONSTRAINT podcasts_url_unique UNIQUE (url);

ALTER TABLE ONLY public.queue_states
    ADD CONSTRAINT queue_states_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.radio_stations
    ADD CONSTRAINT radio_stations_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.ratings
    ADD CONSTRAINT ratings_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.ratings
    ADD CONSTRAINT ratings_user_id_rateable_id_rateable_type_unique UNIQUE (user_id, rateable_id, rateable_type);

ALTER TABLE ONLY public.role_has_permissions
    ADD CONSTRAINT role_has_permissions_pkey PRIMARY KEY (permission_id, role_id);

ALTER TABLE ONLY public.roles
    ADD CONSTRAINT roles_name_guard_name_unique UNIQUE (name, guard_name);

ALTER TABLE ONLY public.roles
    ADD CONSTRAINT roles_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.scanned_files
    ADD CONSTRAINT scanned_files_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.settings
    ADD CONSTRAINT settings_organization_id_key_unique UNIQUE (organization_id, key);

ALTER TABLE ONLY public.song_analyses
    ADD CONSTRAINT song_analyses_pkey PRIMARY KEY (song_id);

ALTER TABLE ONLY public.songs
    ADD CONSTRAINT songs_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.songs
    ADD CONSTRAINT songs_podcast_id_episode_guid_unique UNIQUE (podcast_id, episode_guid);

ALTER TABLE ONLY public.themes
    ADD CONSTRAINT themes_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.transcodes
    ADD CONSTRAINT transcodes_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.transcodes
    ADD CONSTRAINT transcodes_song_id_bit_rate_is_preview_unique UNIQUE (song_id, bit_rate, is_preview);

ALTER TABLE ONLY public.users
    ADD CONSTRAINT users_email_unique UNIQUE (email);

ALTER TABLE ONLY public.users
    ADD CONSTRAINT users_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.users
    ADD CONSTRAINT users_public_id_unique UNIQUE (public_id);

ALTER TABLE ONLY public.users
    ADD CONSTRAINT users_sso_provider_sso_id_unique UNIQUE (sso_provider, sso_id);

ALTER TABLE ONLY public.users
    ADD CONSTRAINT users_subsonic_api_key_hash_unique UNIQUE (subsonic_api_key_hash);

CREATE INDEX agent_conversation_messages_conversation_id_index ON public.agent_conversation_messages USING btree (conversation_id);

CREATE INDEX agent_conversation_messages_user_id_index ON public.agent_conversation_messages USING btree (user_id);

CREATE INDEX agent_conversations_user_id_updated_at_index ON public.agent_conversations USING btree (user_id, updated_at);

CREATE INDEX albums_artist_id_index ON public.albums USING btree (artist_id);

CREATE INDEX albums_artist_name_index ON public.albums USING btree (artist_name);

CREATE INDEX albums_mbid_index ON public.albums USING btree (mbid);

CREATE INDEX albums_name_fulltext ON public.albums USING gin (to_tsvector('english'::regconfig, (name)::text));

CREATE INDEX albums_user_id_index ON public.albums USING btree (user_id);

CREATE INDEX artists_mbid_index ON public.artists USING btree (mbid);

CREATE INDEX artists_user_id_index ON public.artists USING btree (user_id);

CREATE INDEX audits_auditable_type_auditable_id_index ON public.audits USING btree (auditable_type, auditable_id);

CREATE INDEX audits_user_id_user_type_index ON public.audits USING btree (user_id, user_type);

CREATE INDEX conversation_index ON public.agent_conversation_messages USING btree (conversation_id, user_id, updated_at);

CREATE INDEX duplicate_uploads_existing_song_id_index ON public.duplicate_uploads USING btree (existing_song_id);

CREATE INDEX duplicate_uploads_user_id_index ON public.duplicate_uploads USING btree (user_id);

CREATE INDEX embeds_embeddable_id_index ON public.embeds USING btree (embeddable_id);

CREATE INDEX embeds_user_id_index ON public.embeds USING btree (user_id);

CREATE INDEX encyclopedia_cache_expiration_index ON public.encyclopedia_cache USING btree (expiration);

CREATE INDEX favorites_position_index ON public.favorites USING btree ("position");

CREATE INDEX favorites_user_id_favoriteable_type_index ON public.favorites USING btree (user_id, favoriteable_type);

CREATE INDEX folders_parent_id_index ON public.folders USING btree (parent_id);

CREATE INDEX genre_song_genre_id_index ON public.genre_song USING btree (genre_id);

CREATE INDEX genre_song_song_id_index ON public.genre_song USING btree (song_id);

CREATE INDEX interactions_song_id_user_id_last_played_at_index ON public.interactions USING btree (song_id, user_id, last_played_at);

CREATE INDEX interactions_user_id_song_id_index ON public.interactions USING btree (user_id, song_id);

CREATE INDEX jobs_queue_index ON public.jobs USING btree (queue);

CREATE INDEX model_has_permissions_model_id_model_type_index ON public.model_has_permissions USING btree (model_id, model_type);

CREATE INDEX model_has_roles_model_id_model_type_index ON public.model_has_roles USING btree (model_id, model_type);

CREATE INDEX organizations_owner_id_index ON public.organizations USING btree (owner_id);

CREATE INDEX passkeys_user_id_index ON public.passkeys USING btree (user_id);

CREATE INDEX password_resets_email_index ON public.password_resets USING btree (email);

CREATE INDEX password_resets_token_index ON public.password_resets USING btree (token);

CREATE INDEX personal_access_tokens_tokenable_type_tokenable_id_index ON public.personal_access_tokens USING btree (tokenable_type, tokenable_id);

CREATE INDEX playlist_collaboration_tokens_playlist_id_index ON public.playlist_collaboration_tokens USING btree (playlist_id);

CREATE INDEX playlist_folders_parent_id_index ON public.playlist_folders USING btree (parent_id);

CREATE INDEX playlist_folders_user_id_index ON public.playlist_folders USING btree (user_id);

CREATE INDEX playlist_playlist_folder_playlist_id_index ON public.playlist_playlist_folder USING btree (playlist_id);

CREATE INDEX playlist_song_playlist_id_position_index ON public.playlist_song USING btree (playlist_id, "position");

CREATE INDEX playlist_song_playlist_id_song_id_index ON public.playlist_song USING btree (playlist_id, song_id);

CREATE INDEX playlist_song_position_index ON public.playlist_song USING btree ("position");

CREATE INDEX playlist_song_song_id_index ON public.playlist_song USING btree (song_id);

CREATE INDEX playlist_song_user_id_index ON public.playlist_song USING btree (user_id);

CREATE INDEX playlist_user_playlist_id_index ON public.playlist_user USING btree (playlist_id);

CREATE INDEX playlist_user_user_id_index ON public.playlist_user USING btree (user_id);

CREATE INDEX plays_song_id_index ON public.plays USING btree (song_id);

CREATE INDEX plays_user_id_played_at_index ON public.plays USING btree (user_id, played_at);

CREATE INDEX podcast_user_podcast_id_index ON public.podcast_user USING btree (podcast_id);

CREATE INDEX podcast_user_user_id_podcast_id_index ON public.podcast_user USING btree (user_id, podcast_id);

CREATE INDEX podcasts_added_by_index ON public.podcasts USING btree (added_by);

CREATE INDEX queue_states_current_song_id_index ON public.queue_states USING btree (current_song_id);

CREATE INDEX queue_states_user_id_index ON public.queue_states USING btree (user_id);

CREATE INDEX radio_stations_user_id_index ON public.radio_stations USING btree (user_id);

CREATE INDEX ratings_user_id_rateable_type_index ON public.ratings USING btree (user_id, rateable_type);

CREATE INDEX role_has_permissions_role_id_index ON public.role_has_permissions USING btree (role_id);

CREATE INDEX scanned_files_scan_id_path_hash_index ON public.scanned_files USING btree (scan_id, path_hash);

CREATE INDEX songs_album_id_index ON public.songs USING btree (album_id);

CREATE INDEX songs_album_id_is_public_owner_id_index ON public.songs USING btree (album_id, is_public, owner_id);

CREATE INDEX songs_album_name_index ON public.songs USING btree (album_name);

CREATE INDEX songs_artist_id_album_id_index ON public.songs USING btree (artist_id, album_id);

CREATE INDEX songs_artist_id_index ON public.songs USING btree (artist_id);

CREATE INDEX songs_artist_name_index ON public.songs USING btree (artist_name);

CREATE INDEX songs_created_at_id_index ON public.songs USING btree (created_at, id);

CREATE INDEX songs_folder_id_index ON public.songs USING btree (folder_id);

CREATE INDEX songs_is_public_index ON public.songs USING btree (is_public);

CREATE INDEX songs_length_id_index ON public.songs USING btree (length, id);

CREATE INDEX songs_lyrics_fulltext ON public.songs USING gin (to_tsvector('english'::regconfig, lyrics));

CREATE INDEX songs_mbid_index ON public.songs USING btree (mbid);

CREATE INDEX songs_owner_id_hash_index ON public.songs USING btree (owner_id, hash);

CREATE INDEX songs_owner_id_index ON public.songs USING btree (owner_id);

CREATE INDEX songs_path_hash_index ON public.songs USING btree (path_hash);

CREATE INDEX songs_podcast_id_index ON public.songs USING btree (podcast_id);

CREATE INDEX songs_storage_index ON public.songs USING btree (storage);

CREATE INDEX songs_title_fulltext ON public.songs USING gin (to_tsvector('english'::regconfig, (title)::text));

CREATE INDEX songs_title_sort_index ON public.songs USING btree (title_sort);

CREATE INDEX songs_track_disc_index ON public.songs USING btree (track, disc);

CREATE INDEX songs_year_id_index ON public.songs USING btree (year, id);

CREATE INDEX themes_user_id_index ON public.themes USING btree (user_id);

CREATE INDEX transcodes_song_id_index ON public.transcodes USING btree (song_id);

CREATE INDEX users_invitation_token_index ON public.users USING btree (invitation_token);

CREATE INDEX users_invited_by_id_index ON public.users USING btree (invited_by_id);

CREATE INDEX users_organization_id_index ON public.users USING btree (organization_id);

CREATE INDEX users_sso_id_index ON public.users USING btree (sso_id);

ALTER TABLE ONLY public.albums
    ADD CONSTRAINT albums_artist_id_foreign FOREIGN KEY (artist_id) REFERENCES public.artists(id) ON UPDATE CASCADE ON DELETE CASCADE;

ALTER TABLE ONLY public.albums
    ADD CONSTRAINT albums_user_id_foreign FOREIGN KEY (user_id) REFERENCES public.users(id) ON UPDATE CASCADE ON DELETE CASCADE;

ALTER TABLE ONLY public.artists
    ADD CONSTRAINT artists_user_id_foreign FOREIGN KEY (user_id) REFERENCES public.users(id) ON UPDATE CASCADE ON DELETE CASCADE;

ALTER TABLE ONLY public.duplicate_uploads
    ADD CONSTRAINT duplicate_uploads_existing_song_id_foreign FOREIGN KEY (existing_song_id) REFERENCES public.songs(id) ON DELETE SET NULL;

ALTER TABLE ONLY public.duplicate_uploads
    ADD CONSTRAINT duplicate_uploads_user_id_foreign FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.embeds
    ADD CONSTRAINT embeds_user_id_foreign FOREIGN KEY (user_id) REFERENCES public.users(id) ON UPDATE CASCADE ON DELETE CASCADE;

ALTER TABLE ONLY public.favorites
    ADD CONSTRAINT favorites_user_id_foreign FOREIGN KEY (user_id) REFERENCES public.users(id);

ALTER TABLE ONLY public.folders
    ADD CONSTRAINT folders_parent_id_foreign FOREIGN KEY (parent_id) REFERENCES public.folders(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.genre_song
    ADD CONSTRAINT genre_song_genre_id_foreign FOREIGN KEY (genre_id) REFERENCES public.genres(id) ON UPDATE CASCADE ON DELETE CASCADE;

ALTER TABLE ONLY public.genre_song
    ADD CONSTRAINT genre_song_song_id_foreign FOREIGN KEY (song_id) REFERENCES public.songs(id) ON UPDATE CASCADE ON DELETE CASCADE;

ALTER TABLE ONLY public.hidden_songs
    ADD CONSTRAINT hidden_songs_song_id_foreign FOREIGN KEY (song_id) REFERENCES public.songs(id) ON UPDATE CASCADE ON DELETE CASCADE;

ALTER TABLE ONLY public.hidden_songs
    ADD CONSTRAINT hidden_songs_user_id_foreign FOREIGN KEY (user_id) REFERENCES public.users(id) ON UPDATE CASCADE ON DELETE CASCADE;

ALTER TABLE ONLY public.interactions
    ADD CONSTRAINT interactions_song_id_foreign FOREIGN KEY (song_id) REFERENCES public.songs(id) ON UPDATE CASCADE ON DELETE CASCADE;

ALTER TABLE ONLY public.interactions
    ADD CONSTRAINT interactions_user_id_foreign FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.model_has_permissions
    ADD CONSTRAINT model_has_permissions_permission_id_foreign FOREIGN KEY (permission_id) REFERENCES public.permissions(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.model_has_roles
    ADD CONSTRAINT model_has_roles_role_id_foreign FOREIGN KEY (role_id) REFERENCES public.roles(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.organizations
    ADD CONSTRAINT organizations_owner_id_foreign FOREIGN KEY (owner_id) REFERENCES public.users(id) ON DELETE SET NULL;

ALTER TABLE ONLY public.passkeys
    ADD CONSTRAINT passkeys_user_id_foreign FOREIGN KEY (user_id) REFERENCES public.users(id) ON UPDATE CASCADE ON DELETE CASCADE;

ALTER TABLE ONLY public.playlist_collaboration_tokens
    ADD CONSTRAINT playlist_collaboration_tokens_playlist_id_foreign FOREIGN KEY (playlist_id) REFERENCES public.playlists(id) ON UPDATE CASCADE ON DELETE CASCADE;

ALTER TABLE ONLY public.playlist_user
    ADD CONSTRAINT playlist_collaborators_playlist_id_foreign FOREIGN KEY (playlist_id) REFERENCES public.playlists(id) ON UPDATE CASCADE ON DELETE CASCADE;

ALTER TABLE ONLY public.playlist_user
    ADD CONSTRAINT playlist_collaborators_user_id_foreign FOREIGN KEY (user_id) REFERENCES public.users(id) ON UPDATE CASCADE ON DELETE CASCADE;

ALTER TABLE ONLY public.playlist_folders
    ADD CONSTRAINT playlist_folders_parent_id_foreign FOREIGN KEY (parent_id) REFERENCES public.playlist_folders(id) ON UPDATE CASCADE ON DELETE SET NULL;

ALTER TABLE ONLY public.playlist_folders
    ADD CONSTRAINT playlist_folders_user_id_foreign FOREIGN KEY (user_id) REFERENCES public.users(id) ON UPDATE CASCADE ON DELETE CASCADE;

ALTER TABLE ONLY public.playlist_playlist_folder
    ADD CONSTRAINT playlist_playlist_folder_folder_id_foreign FOREIGN KEY (folder_id) REFERENCES public.playlist_folders(id) ON UPDATE CASCADE ON DELETE CASCADE;

ALTER TABLE ONLY public.playlist_playlist_folder
    ADD CONSTRAINT playlist_playlist_folder_playlist_id_foreign FOREIGN KEY (playlist_id) REFERENCES public.playlists(id) ON UPDATE CASCADE ON DELETE CASCADE;

ALTER TABLE ONLY public.playlist_song
    ADD CONSTRAINT playlist_song_playlist_id_foreign FOREIGN KEY (playlist_id) REFERENCES public.playlists(id) ON UPDATE CASCADE ON DELETE CASCADE;

ALTER TABLE ONLY public.playlist_song
    ADD CONSTRAINT playlist_song_song_id_foreign FOREIGN KEY (song_id) REFERENCES public.songs(id) ON UPDATE CASCADE ON DELETE CASCADE;

ALTER TABLE ONLY public.playlist_song
    ADD CONSTRAINT playlist_song_user_id_foreign FOREIGN KEY (user_id) REFERENCES public.users(id) ON UPDATE CASCADE ON DELETE CASCADE;

ALTER TABLE ONLY public.plays
    ADD CONSTRAINT plays_song_id_foreign FOREIGN KEY (song_id) REFERENCES public.songs(id) ON UPDATE CASCADE ON DELETE CASCADE;

ALTER TABLE ONLY public.plays
    ADD CONSTRAINT plays_user_id_foreign FOREIGN KEY (user_id) REFERENCES public.users(id) ON UPDATE CASCADE ON DELETE CASCADE;

ALTER TABLE ONLY public.podcast_user
    ADD CONSTRAINT podcast_user_podcast_id_foreign FOREIGN KEY (podcast_id) REFERENCES public.podcasts(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.podcast_user
    ADD CONSTRAINT podcast_user_user_id_foreign FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.podcasts
    ADD CONSTRAINT podcasts_added_by_foreign FOREIGN KEY (added_by) REFERENCES public.users(id) ON DELETE SET NULL;

ALTER TABLE ONLY public.queue_states
    ADD CONSTRAINT queue_states_current_song_id_foreign FOREIGN KEY (current_song_id) REFERENCES public.songs(id) ON UPDATE CASCADE ON DELETE SET NULL;

ALTER TABLE ONLY public.queue_states
    ADD CONSTRAINT queue_states_user_id_foreign FOREIGN KEY (user_id) REFERENCES public.users(id) ON UPDATE CASCADE ON DELETE CASCADE;

ALTER TABLE ONLY public.radio_stations
    ADD CONSTRAINT radio_stations_user_id_foreign FOREIGN KEY (user_id) REFERENCES public.users(id) ON UPDATE CASCADE ON DELETE CASCADE;

ALTER TABLE ONLY public.ratings
    ADD CONSTRAINT ratings_user_id_foreign FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.role_has_permissions
    ADD CONSTRAINT role_has_permissions_permission_id_foreign FOREIGN KEY (permission_id) REFERENCES public.permissions(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.role_has_permissions
    ADD CONSTRAINT role_has_permissions_role_id_foreign FOREIGN KEY (role_id) REFERENCES public.roles(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.settings
    ADD CONSTRAINT settings_organization_id_foreign FOREIGN KEY (organization_id) REFERENCES public.organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.song_analyses
    ADD CONSTRAINT song_analyses_song_id_foreign FOREIGN KEY (song_id) REFERENCES public.songs(id) ON UPDATE CASCADE ON DELETE CASCADE;

ALTER TABLE ONLY public.songs
    ADD CONSTRAINT songs_album_id_foreign FOREIGN KEY (album_id) REFERENCES public.albums(id) ON UPDATE CASCADE ON DELETE CASCADE;

ALTER TABLE ONLY public.songs
    ADD CONSTRAINT songs_artist_id_foreign FOREIGN KEY (artist_id) REFERENCES public.artists(id) ON UPDATE CASCADE ON DELETE CASCADE;

ALTER TABLE ONLY public.songs
    ADD CONSTRAINT songs_folder_id_foreign FOREIGN KEY (folder_id) REFERENCES public.folders(id) ON DELETE SET NULL;

ALTER TABLE ONLY public.songs
    ADD CONSTRAINT songs_owner_id_foreign FOREIGN KEY (owner_id) REFERENCES public.users(id) ON UPDATE CASCADE ON DELETE CASCADE;

ALTER TABLE ONLY public.songs
    ADD CONSTRAINT songs_podcast_id_foreign FOREIGN KEY (podcast_id) REFERENCES public.podcasts(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.themes
    ADD CONSTRAINT themes_user_id_foreign FOREIGN KEY (user_id) REFERENCES public.users(id) ON UPDATE CASCADE ON DELETE CASCADE;

ALTER TABLE ONLY public.transcodes
    ADD CONSTRAINT transcodes_song_id_foreign FOREIGN KEY (song_id) REFERENCES public.songs(id) ON UPDATE CASCADE ON DELETE CASCADE;

ALTER TABLE ONLY public.users
    ADD CONSTRAINT users_invited_by_id_foreign FOREIGN KEY (invited_by_id) REFERENCES public.users(id) ON DELETE SET NULL;

ALTER TABLE ONLY public.users
    ADD CONSTRAINT users_organization_id_foreign FOREIGN KEY (organization_id) REFERENCES public.organizations(id) ON UPDATE CASCADE ON DELETE CASCADE;
