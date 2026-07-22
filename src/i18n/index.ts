import i18next from "i18next";

const en = {
  translation: {
    provider: {
      claude: { name: "Claude" },
      codex: { name: "Codex" },
      gemini: { name: "Gemini" },
    },

    status: {
      ready: "Ready",
      waiting_for_data: "Waiting for data",
      stale: "Stale",
      not_installed: "Not installed",
      auth_expired: "Auth expired",
      unavailable: "Unavailable",
      parse_failed: "Parse failed",
      disabled: "Disabled",
    },

    limit: {
      five_hour: "5-hour",
      weekly: "Weekly",
      resets_at: "Resets at {{time}}",
      used_percent: "{{value}}% used",
    },

    context: {
      used: "Context {{value}}%",
      label: "Context",
    },

    freshness: {
      last_updated: "Updated {{time}} ago",
      just_now: "Just now",
    },

    tray: {
      show: "Show",
      refresh: "Refresh",
      settings: "Settings",
      exit: "Exit",
      installed_notice: "Claude collector installed",
      restored_notice: "Claude collector restored",
      already_installed: "Already installed",
      conflict: "Conflict detected",
    },

    settings: {
      title: "Settings",
      appearance: "Appearance",
      behavior: "Behavior",
      theme: {
        label: "Theme",
        system: "System",
        light: "Light",
        dark: "Dark",
        oled: "OLED",
      },
      language: {
        label: "Language",
        system: "System",
        english: "English",
        traditional_chinese: "Traditional Chinese",
      },
      opacity: {
        label: "Opacity (%)",
      },
      always_on_top: "Always on top",
      show_context_usage: "Show context usage",
      show_current_model: "Show current model",
      polling: {
        label: "Polling interval",
        twenty_sec: "20 seconds",
        one_min: "1 minute",
        two_min: "2 minutes",
      },
      providers: {
        title: "Providers",
        enabled: "Enabled",
        collapsed: "Collapsed",
      },
      save: "Save",
      close: "Close",
    },

    widget: {
      no_providers: "No providers active.\nOpen Settings to configure.",
    },

    onboarding: {
      title: "Claude Code Integration",
      description:
        "The Claude HUD collector runs entirely on your local machine. It requires no API keys or tokens, and is fully event-driven — it only captures data when Claude Code emits events, so it never polls or sends data externally.",
      details: {
        local: "Runs locally on your machine",
        no_token: "No API keys or tokens required",
        event: "Event-driven, not polling",
      },
      accept: "Install",
      decline: "Decline",
      revisit: "Revisit integration settings",
    },

    validation: {
      opacity_range: "Opacity must be between 20 and 100",
      invalid_interval: "Invalid polling interval",
      save_failed: "Failed to save: {{error}}",
    },

    error: {
      bootstrap_failed: "Failed to load HUD data",
      retry: "Retry",
    },
  },
};

const zhTW = {
  translation: {
    provider: {
      claude: { name: "Claude" },
      codex: { name: "Codex" },
      gemini: { name: "Gemini" },
    },

    status: {
      ready: "就緒",
      waiting_for_data: "等待資料",
      stale: "資料過期",
      not_installed: "未安裝",
      auth_expired: "驗證已過期",
      unavailable: "無法使用",
      parse_failed: "解析失敗",
      disabled: "已停用",
    },

    limit: {
      five_hour: "5 小時",
      weekly: "每週",
      resets_at: "重置時間：{{time}}",
      used_percent: "已用 {{value}}%",
    },

    context: {
      used: "Context {{value}}%",
      label: "Context",
    },

    freshness: {
      last_updated: "{{time}}前更新",
      just_now: "剛剛",
    },

    tray: {
      show: "顯示",
      refresh: "重新整理",
      settings: "設定",
      exit: "結束",
      installed_notice: "Claude 收集器已安裝",
      restored_notice: "Claude 收集器已還原",
      already_installed: "已安裝",
      conflict: "偵測到衝突",
    },

    settings: {
      title: "設定",
      appearance: "外觀",
      behavior: "行為",
      theme: {
        label: "主題",
        system: "跟隨系統",
        light: "淺色",
        dark: "深色",
        oled: "OLED",
      },
      language: {
        label: "語言",
        system: "跟隨系統",
        english: "英文",
        traditional_chinese: "繁體中文",
      },
      opacity: {
        label: "不透明度 (%)",
      },
      always_on_top: "視窗置頂",
      show_context_usage: "顯示 Context 用量",
      show_current_model: "顯示目前模型",
      polling: {
        label: "輪詢間隔",
        twenty_sec: "20 秒",
        one_min: "1 分鐘",
        two_min: "2 分鐘",
      },
      providers: {
        title: "供應商",
        enabled: "啟用",
        collapsed: "收合",
      },
      save: "儲存",
      close: "關閉",
    },

    widget: {
      no_providers: "目前無啟用的供應商。\n請開啟「設定」進行設定。",
    },

    onboarding: {
      title: "Claude Code 整合",
      description:
        "Claude HUD 收集器完全在本機執行，不需要任何 API 金鑰或 Token。它採用事件驅動架構——只有在 Claude Code 觸發事件時才會擷取資料，不會主動輪詢，也不會將資料傳送到外部伺服器。",
      details: {
        local: "在本機執行",
        no_token: "不需要 API 金鑰或 Token",
        event: "事件驅動，非輪詢",
      },
      accept: "安裝",
      decline: "略過",
      revisit: "重新檢視整合設定",
    },

    validation: {
      opacity_range: "不透明度必須介於 20 到 100 之間",
      invalid_interval: "無效的輪詢間隔",
      save_failed: "儲存失敗：{{error}}",
    },

    error: {
      bootstrap_failed: "無法載入 HUD 資料",
      retry: "重試",
    },
  },
};

const i18n = i18next.createInstance();

i18n.init({
  lng: "en",
  fallbackLng: "en",
  resources: {
    en,
    "zh-TW": zhTW,
  },
  interpolation: { escapeValue: false },
});

export default i18n;
