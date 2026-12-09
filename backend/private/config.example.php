<?php
/**
 * Copy to backend/private/config.php, outside the public web root.
 * Client-safe provider keys are deliberately placeholders; no viewer token is
 * needed by apikeys.php or the Flickr proxy.
 */
return [
    // Flickr's API secret stays private; only the public API key is returned
    // by apikeys.php. User OAuth tokens are supplied to the HTTPS upload proxy.
    'flickr' => [
        'api_key' => 'REPLACE_WITH_FLICKR_API_KEY',
        'api_secret' => 'REPLACE_WITH_PRIVATE_FLICKR_API_SECRET',
    ],
    'client_config' => [
        'config_version' => '1',
        'refresh_after_seconds' => 3600,
        'features' => [
            'gif_picker' => true,
            'gif_inline' => true,
            'youtube_previews' => false,
            'profile_banners' => true,
            'profile_badges' => true,
        ],
        'services' => [
            'giphy' => ['enabled' => true, 'api_key' => 'REPLACE_WITH_PUBLIC_GIPHY_API_KEY'],
            'giphy_sdk' => ['enabled' => true, 'api_key' => 'REPLACE_WITH_PUBLIC_GIPHY_SDK_KEY'],
            'klipy' => ['enabled' => true, 'api_key' => 'REPLACE_WITH_PUBLIC_KLIPY_KEY'],
            'tasia_feedback' => ['enabled' => false, 'base_url' => '', 'client_token' => ''],
            'tasia_feedback_form' => ['enabled' => false, 'base_url' => '', 'client_token' => ''],
            'tasia_config' => ['enabled' => true, 'base_url' => 'https://api.tasiaviewer.work/viewer/config/config.json', 'client_token' => ''],
            'tasia_grids' => ['enabled' => true, 'base_url' => 'https://api.tasiaviewer.work/viewer/config/grid.xml', 'client_token' => ''],
            'tasia_grids_news' => ['enabled' => true, 'base_url' => 'https://api.tasiaviewer.work/viewer/config/news.txt', 'client_token' => ''],
            'primfeed' => ['enabled' => true, 'api_key' => 'REPLACE_WITH_PUBLIC_PRIMFEED_VIEWER_CLIENT_ID'],
            // apikeys.php publishes the public key from the private top-level
            // flickr entry above; no shared viewer token is needed.
            'flickr' => ['enabled' => true],
            'viewer_update' => ['enabled' => false, 'url' => ''],
        ],
    ],
    // Shared weather is optional. Leave both entries out to use the default
    // private data directory and gateway-only admin protection. Set data_dir
    // to an absolute path outside the web root when the host needs one; do not
    // put a placeholder there, and never put a credential in this section.
    // The admin panel can create admin-users.json beside the weather documents
    // to enable its private multi-user login; that file holds password hashes,
    // never plaintext, and is also outside the web root.
    // 'weather' => [
    //     'data_dir' => '/absolute/private/path/weather-data',
    //     'admin_ips' => ['203.0.113.10'],
    // ],
    // Tasia accounts for the browser viewer (/viewerauth/): the Tasia login
    // that comes before the viewer's grid login. Needs PHP's pdo_sqlite. The
    // SQLite database and its WAL files must sit outside the web root; the
    // service refuses a data_dir under the document root. Never put a
    // credential in this section: the accounts are the database's own.
    // 'account' => [
    //     'data_dir' => '/absolute/private/path/account-data',
    //     'allow_registration' => false, // public registration requires explicit true
    //     'allow_login' => false, // explicit opt-in after reviewing availability risks
    //     'bridge_ticket_issuance' => false, // experimental; do not enable before security review
    //     'allowed_origins' => [
    //         'https://web.tasiaviewer.work',
    //         'https://webapi.tasiaviewer.work',
    //     ],
    //     'viewer_url' => 'https://web.tasiaviewer.work/',
    //     'cookie_name' => 'tasia_account',
    //     'cookie_secure' => true,
    //     'cookie_samesite' => 'Lax',
    //     'cookie_path' => '/',
    // ],
];
