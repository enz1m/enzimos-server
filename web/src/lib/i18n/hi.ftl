# enzimOS Server web UI, English.

app-name = enzimOS सर्वर

## Sign-in and setup

setup-title = इस सर्वर को सेट करें
setup-intro = व्यवस्थापक खाता बनाएँ. सेटअप कोड सर्वर से जुड़े मॉनिटर पर दिखाया जाता है।
setup-code = सेटअप कोड
setup-name = उपयोगकर्ता नाम
setup-name-hint = छोटे अक्षर, अंक, - और _
setup-password = पासवर्ड
setup-password-hint = कम से कम 12 अक्षर
setup-password-confirm = पासवर्ड दोहराएँ
setup-submit = व्यवस्थापक बनाएँ
setup-passwords-differ = पासवर्ड अलग हैं.
login-title = { $server } में साइन इन करें
login-name = उपयोगकर्ता नाम
login-password = पासवर्ड
login-submit = साइन इन करें
login-code-title = अपना प्रमाणक कोड दर्ज करें
login-code-intro = अपना प्रमाणक ऐप खोलें और { $server } के लिए कोड दर्ज करें।
login-code = छह अंकों का कोड या पुनर्प्राप्ति कोड
login-code-submit = जारी रखें
login-back = वापस
sign-out = साइन आउट करें

## Errors, by API error code

error-wrong-credentials = ग़लत नाम या पासवर्ड.
error-wrong-code = ग़लत कोड.
error-too-many-attempts = बहुत अधिक प्रयास. { $seconds } सेकंड में पुनः प्रयास करें।
error-sign-in-expired = इसमें बहुत अधिक समय लगा। पुनः साइन इन करें.
error-password-too-short = कम से कम 12 अक्षरों का प्रयोग करें.
error-invalid-name = एक अक्षर से शुरू करते हुए छोटे अक्षरों, अंकों, - और _ का प्रयोग करें।
error-forbidden = वह कोड सर्वर की स्क्रीन पर मौजूद कोड नहीं है.
error-already-set-up = इस सर्वर पर पहले से ही एक व्यवस्थापक है. इसके बजाय साइन इन करें.
error-unreachable = सर्वर जवाब नहीं दे रहा है.
error-generic = कुछ गलत हो गया ({ $code })।

## Navigation

nav-overview = अवलोकन
nav-notifications = सूचनाएँ
nav-group-system = सिस्टम

## Overview

overview-title = अवलोकन
overview-subtitle = { $server } · { $uptime } के लिए चल रहा है
stat-cpu = प्रोसेसर
stat-cpu-detail = { $count ->
    [one]1 कोर
   *[other]{ $count } कोर
}· लोड { $load }
stat-memory = याद
stat-memory-detail = { $used } का { $total }
stat-network = नेटवर्क
stat-network-value = ↓ { $down }/एस
stat-network-detail = ↑ { $up }/s भेजा गया
stat-uptime = के लिये खड़ा होना
stat-storage = संग्रहण
stat-storage-detail = { $used } का { $size } इंच{ $count ->
    [one]एक पूल
   *[other]{ $count } पूल
}
stat-storage-none = अभी तक कोई पूल नहीं
overview-apps = ऐप्स
overview-apps-all = सभी ऐप्स
overview-app-open = { $name } खोलें
overview-app-start = प्रारंभ { $name }
overview-app-stop = रोकें{ $name }
overview-pools = ताल
overview-pools-all = पूल प्रबंधित करें
overview-pool-free = { $free } { $size } से मुक्त
overview-disks-all = सभी डिस्क
overview-disks-summary = { $count ->
    [one]एक डिस्क
   *[other]{ $count } डिस्क
}, { $healthy } स्वस्थ
overview-disks-fine = किसी डिस्क पर ध्यान देने की आवश्यकता नहीं है
disks-title = डिस्क
disks-description = इस सर्वर की प्रत्येक डिस्क और SMART इसके बारे में क्या रिपोर्ट करता है।
disks-empty = कोई डिस्क नहीं मिली.
disks-unavailable = डिस्क विवरण अभी उपलब्ध नहीं है.
disk-subtitle = { $device } · { $size } { $transport } { $kind }{ $temperature ->
    [none] {""}
   *[other]{" "}· { $temperature } डिग्री सेल्सियस
}
disk-kind-hdd = हार्ड डिस्क
disk-kind-ssd = SSD
health-good = स्वस्थ
health-attention = ध्यान देने की जरूरत है
health-failing = असफलता
health-unknown = कोई स्मार्ट डेटा नहीं
notifications-title = सूचनाएँ
notifications-empty = कोई नई बात नहीं। डिस्क चेतावनियाँ और अन्य घटनाएँ यहाँ दिखाई देती हैं।
notifications-mark-read = सभी को पढ़ा हुआ मार्क करें
notification-unread = अपठित ग

## Durations

uptime-days = { $days ->
    [one]1 दिन
   *[other]{ $days } दिन
}, { $hours ->
    [one]1 घंटा
   *[other]{ $hours } घंटे
}
uptime-hours = { $hours ->
    [one]1 घंटा
   *[other]{ $hours } घंटे
}, { $minutes } मिनट
uptime-minutes = { $minutes } मि

## Common

cancel = रद्द करें
close = बंद करें
loading = लोड हो रहा है…
name-hint = छोटे अक्षर, अंक, - और _
name-invalid = छोटे अक्षर से प्रारंभ करें; फिर छोटे अक्षरों, अंकों, - और _ का उपयोग करें।

## Storage and users navigation

nav-group-storage = संग्रहण
nav-disks = डिस्क
pools-view = दिखाएँ
pools-tab = पूल ({ $count })
disks-tab = डिस्क ({ $count })
nav-pools = ताल
nav-shares = शेयरों
nav-snapshots = स्नैपशॉट्स
nav-import = आयात करें
nav-files = फ़ाइलें
nav-users = उपयोगकर्ताओं
storage-unavailable = भंडारण की जानकारी उपलब्ध नहीं है

## Reviewing a change

change-review = समीक्षा
change-back = वापस
change-planning = डिस्क की जाँच हो रही है...
change-running = कार्यरत…
change-review-again = पुनः समीक्षा करें
change-failed-unchanged = कुछ भी नहीं बदला गया. सर्वर अब क्या पाता है यह देखने के लिए इसकी दोबारा समीक्षा करें।
change-failed-partial = परिवर्तन प्रारंभ हुआ और अधूरा हो सकता है. डिस्क की जाँच करें, फिर उसकी दोबारा समीक्षा करें।
change-failed-unknown = परिवर्तन समाप्त नहीं हुआ. परिणाम की जाँच करें, फिर उसकी दोबारा समीक्षा करें।
step-checking-disks = जाँच की जा रही है कि डिस्क वही हैं जिनकी आपने समीक्षा की थी...
step-creating = बनाया जा रहा है...
step-importing = केवल-पढ़ने के लिए आयात किया जा रहा है...
step-mounting = केवल-पढ़ने के लिए माउंट किया जा रहा है...
step-merging = फ़ोल्डरों को मर्ज किया जा रहा है...
step-sharing = साझा कर रहा हूँ...
step-unsharing = शेयरों को रोकना...
step-unmounting = अनमाउंटिंग...
step-configuring = कॉन्फ़िगर किया जा रहा है...
step-erasing = समता डिस्क मिटाया जा रहा है...
step-formatting = स्वरूपण...
step-syncing = कंप्यूटिंग समता; बड़ी डिस्क पर इसमें घंटों लग सकते हैं...
step-replacing = प्रतिस्थापित किया जा रहा है...
step-resilvering = डेटा को नई डिस्क पर कॉपी करना; इसमें घंटों लग सकते हैं...
step-balancing = सब कुछ फिर से प्रतिबिंबित करना...
step-replace-format = नई डिस्क को फ़ॉर्मेट किया जा रहा है...
step-replace-rebuild = समता से फ़ाइलों का पुनर्निर्माण; इसमें घंटों लग सकते हैं...
step-replace-check = पुनर्निर्मित फ़ाइलों की जाँच की जा रही है...
step-replace-sync = समता अद्यतन किया जा रहा है...
plan-erases = इन डिस्क पर मौजूद सभी चीज़ें मिटा दी जाएंगी. जांचें कि सीरियल नंबर आपके द्वारा उपयोग की जाने वाली डिस्क से मेल खाते हैं।
plan-erases-parity = { $serial } पर पुरानी अनरेड समता मिटा दी गई है। डेटा डिस्क पर फ़ाइलें स्पर्श नहीं की जाती हैं। जांचें कि सीरियल नंबर उस डिस्क से मेल खाता है जिसका आप उपयोग करना चाहते हैं।
plan-erases-replace = { $serial } पर सब कुछ मिटा दिया गया है। यह जिस डिस्क को प्रतिस्थापित करता है उस पर लिखा नहीं जाता है।
plan-erases-disk = मिटाने से { $disk } पर विभाजन तालिका और फ़ाइल सिस्टम हस्ताक्षर हट जाते हैं ताकि डिस्क का पुन: उपयोग किया जा सके। इसकी फ़ाइलें अब खोली नहीं जा सकतीं, और इसे पूर्ववत भी नहीं किया जा सकता; डेटा स्वयं अभी भी पुनर्प्राप्त करने योग्य हो सकता है। जांचें कि { $disk } वह डिस्क है जिसे आप मिटाना चाहते हैं।
plan-from-parity = समता को अंतिम बार { $when } अद्यतन किया गया था। तब से { $serial } पर फ़ाइलों में किए गए परिवर्तन खो गए हैं।
plan-replaces = के स्थान पर
plan-replacement = नई डिस्क
plan-old-missing = missing
plan-old-missing-disk = गुम डिस्क
plan-from-parity-never = समता अभी तक अद्यतन नहीं की गई है, इसलिए सभी फ़ाइलें दोबारा नहीं बनाई जा सकतीं।
plan-from-parity-failed = पिछला समता अद्यतन विफल रहा, इसलिए हाल के परिवर्तन भी खो सकते हैं।
plan-replace-encrypted = नई डिस्क भी एन्क्रिप्टेड है. सरणी अभी भी उसी अनरेड पासफ़्रेज़ के साथ अनलॉक होती है।
plan-name = नाम
plan-layout = लेआउट
plan-layout-value = { $layout } ({ $kind })
plan-step-zfs-import = पूल को केवल पढ़ने के लिए आयात करें
plan-step-zfs-mount = इसके फ़ाइल सिस्टम को केवल-पढ़ने के लिए खोलें; एन्क्रिप्टेड वाले लॉक रहते हैं
plan-step-share-folders = प्रत्येक शीर्ष-स्तरीय फ़ोल्डर को केवल पढ़ने के लिए साझा करें
plan-step-unraid-mount = प्रत्येक डेटा डिस्क को केवल पढ़ने के लिए खोलें
plan-step-unraid-merge = डिस्क के प्रत्येक फ़ोल्डर को एक दृश्य में संयोजित करें
plan-step-lvm-activate = वॉल्यूम समूह खोलें और प्रत्येक वॉल्यूम को केवल पढ़ने योग्य बनाएं
plan-step-lvm-mount = प्रत्येक वॉल्यूम के फ़ाइल सिस्टम को केवल-पढ़ने के लिए खोलें; VM एक रीड-ओनली लूप डिवाइस के माध्यम से डिस्क करता है
plan-step-parity-untouched = समता डिस्क को अछूता छोड़ें
plan-step-unshare = इसके फ़ोल्डर साझा करना बंद करें
plan-step-unmount = डिस्क बंद करें; उन पर कुछ भी नहीं बदलता
plan-step-array-mount = प्रत्येक प्रारंभ में प्रत्येक डेटा डिस्क को रीड-राइट खोलें
plan-step-array-merge = डिस्क को एक पूल में संयोजित करें; नई फ़ाइलें सबसे अधिक खाली स्थान वाली डिस्क पर जाती हैं
plan-step-array-shares = प्रत्येक शीर्ष-स्तरीय फ़ोल्डर साझा करें
plan-step-parity-erase = पुरानी समता डिस्क मिटाएँ
plan-step-parity-format = इसे SnapRAID समता के लिए प्रारूपित करें
plan-step-parity-config = इसके साथ प्रत्येक डेटा डिस्क को सुरक्षित रखें
plan-step-parity-sync = अब समता की गणना करें, फिर हर रात
plan-step-replace-zfs = पुरानी डिस्क के स्थान पर नई डिस्क जोड़ें
plan-step-replace-resilver = अन्य डिस्क से डेटा को इस पर कॉपी करें। इसके ख़त्म होने तक पूल की कोई दूसरी प्रति नहीं है, इसलिए अन्य डिस्क को कनेक्ट रखें
plan-step-replace-btrfs = दूसरी डिस्क से डेटा को नई डिस्क पर कॉपी करें
plan-step-replace-balance = सुनिश्चित करें कि सब कुछ दोबारा प्रतिबिंबित हो
plan-step-replace-format = पुरानी डिस्क के स्थान पर नई डिस्क को फॉर्मेट करें
plan-step-replace-rebuild = समता से इसकी फ़ाइलों का पुनर्निर्माण करें
plan-step-replace-check = समता के विरुद्ध पुनर्निर्मित फ़ाइलों की जाँच करें
plan-step-replace-sync = समता अद्यतन करें
plan-adopts = इन डिस्क पर लिखने से अनरेड की समता पुरानी हो जाती है। जब तक आप इसे यहां सेट नहीं करते तब तक सरणी में कोई समानता नहीं है। डिस्क बाद में अनरेड में वापस जा सकती है, लेकिन अनरेड को फिर अपनी समता का पुनर्निर्माण करना होगा।
plan-writes-nothing = इन डिस्क पर कुछ भी नहीं लिखा है. आप उन्हें किसी भी समय उस सिस्टम पर वापस कर सकते हैं जहां से वे आए हैं।
plan-keeps-files = फ़ाइलें जहां हैं वहीं रुक जाती हैं; केवल हिस्सा जाता है.
plan-capacity = प्रयोग करने योग्य स्थान
plan-path = स्थान
plan-disks = { $count ->
    [one]1 डिस्क
   *[other]{ $count } डिस्क
}
plan-untouched = { $count ->
    [one]अछूता छोड़ दिया
   *[other]अछूता छोड़ दिया ({ $count })
}
plan-commands = आदेश

## Disks

disks-page-title = डिस्क
disks-page-description = सर्वर में प्रत्येक डिस्क और उस पर क्या है। पुराने डेटा वाली डिस्क केवल तभी लिखी जाती है जब आप उसे मिटाते हैं।
disks-unused-title = पूल के लिए तैयार
disks-unused-description = खाली डिस्क, एक नए पूल के लिए तैयार।
disks-in-use-title = उपयोग में
disks-foreign-title = अप्रयुक्त, पुराने डेटा के साथ
disks-foreign-description = किसी पूल या डिस्क को उसकी फ़ाइलों को केवल-पढ़ने के लिए खोलने के लिए आयात करें, या पूल में उपयोग करने के लिए किसी डिस्क को मिटा दें। यहाँ कुछ भी तब तक नहीं लिखा जाता जब तक आप उसे मिटा न दें।
disk-identity-shared = इसकी पहचान अद्वितीय नहीं है (दूसरा नामस्थान या पथ), इसलिए इसे मिटाया नहीं जा सकता या पूल में उपयोग नहीं किया जा सकता
disk-line = { $device } · { $size } · { $transport }
disk-unnamed = अनाम डिस्क
disk-erase = डिस्क मिटाएँ…
disk-erase-why = इस डिस्क को मिटा दें
disk-erase-hint = इसमें अभी भी पुराना डेटा मौजूद है। मिटाने से विभाजन तालिका और फ़ाइल सिस्टम हस्ताक्षर हट जाते हैं ताकि डिस्क का पुन: उपयोग किया जा सके।
disk-erase-title = { $disk } मिटाएं?
disk-erase-confirm = डिस्क मिटाएँ
disk-erase-done = { $disk } मिटा दिया गया है
role-empty = अप्रयुक्त
role-system = सिस्टम
role-pool = पूल { $pool }
role-zfs = ZFS पूल { $pool }
role-unraid-data = अनरेड डेटा · { $filesystem }
role-unraid-data-encrypted = अनरेड डेटा · एन्क्रिप्टेड { $filesystem }
role-unraid-data-locked = अनरेड डेटा · एन्क्रिप्टेड
role-unraid-parity = अविराम समता
role-unraid-flash = अनरेड फ़्लैश
role-proxmox = प्रॉक्समॉक्स एलवीएम
role-plain = { $filesystem }
role-plain-labelled = { $filesystem } “{ $label }”
role-unknown = अज्ञात
role-in-use = उपयोग में
role-note-zfs-host = अंतिम बार { $host } द्वारा उपयोग किया गया

## Pools

pools-title = ताल
pools-description = क्लासिक पूल एक लेआउट का उपयोग करके डिस्क को जोड़ते हैं। अपनी फ़ाइलों का एक अलग बैकअप रखें.
pools-new = नया पूल
pools-none = अभी तक कोई पूल नहीं
pools-none-hint = { $count ->
    [one]1 अप्रयुक्त डिस्क पूल के लिए तैयार है।
   *[other]{ $count } अप्रयुक्त डिस्क पूल के लिए तैयार हैं।
}
pools-none-no-disks = पूल बनाने के लिए एक खाली डिस्क जोड़ें, या डिस्क के अंतर्गत पुराने डेटा वाली एक डिस्क को मिटा दें।
pool-summary = { $kind } · { $layout } ·{ $disks ->
    [one]1 डिस्क
   *[other]{ $disks } डिस्क
}
pool-usage = { $size } में से { $used } का उपयोग किया गया
pool-name = नाम
pool-filesystem = फ़ाइल सिस्टम
pool-layout = लेआउट
pool-disks = { $count ->
    [one]डिस्क
   *[other]डिस्क (कम से कम { $count })
}
pool-create-confirm = { $count ->
    [one]1 डिस्क मिटाएं और बनाएं
   *[other]{ $count } डिस्क मिटाएं और बनाएं
}
pool-created = पूल { $name } बनाया गया
pool-review-title = { $count ->
    [one]1 डिस्क मिटाएं और "{ $name }" बनाएं?
   *[other]{ $count } डिस्क मिटाएं और "{ $name }" बनाएं?
}
kind-zfs = ZFS
kind-btrfs = btrfs
kind-array = अपनाई गई सारणी
layout-independent = कोई समानता नहीं
layout-snapraid = स्नैपरेड समता
array-no-parity = कोई समानता नहीं
array-no-parity-hint = यदि कोई डिस्क विफल हो जाती है, तो उस पर मौजूद फ़ाइलें खो जाती हैं। पुरानी पैरिटी डिस्क का उपयोग नहीं किया जाता है.
array-unprotected = अरक्षित
array-parity-setup = समता स्थापित करें...
array-parity-snapraid = SnapRAID समता द्वारा संरक्षित
array-parity-synced = समता अंतिम अद्यतन { $when }
array-parity-not-synced = समता की गणना अभी तक नहीं की गई है
array-parity-title = { $name } के लिए समता स्थापित करें
array-parity-intro = SnapRAID पुरानी पैरिटी डिस्क पर पैरिटी रखता है और हर रात इसे अपडेट करता है। यदि एक डिस्क विफल हो जाती है, तो यह फ़ाइलों को फिर से बना सकती है जैसे वे अंतिम अद्यतन के समय थीं; तब से परिवर्तन सुरक्षित नहीं हैं. उस डिस्क पर अनरेड की समता मिट जाती है।
array-parity-review = समता डिस्क मिटाएँ और SnapRAID सेट करें?
array-parity-confirm = मिटाएँ और समता स्थापित करें
array-parity-done = { $name } SnapRAID समता द्वारा संरक्षित है
pool-locked = एन्क्रिप्टेड डिस्क लॉक हैं
pool-locked-hint = प्रत्येक पुनरारंभ पर डिस्क लॉक हो जाती है। जब तक आप उन्हें अनलॉक नहीं करते, { $name } पर फ़ाइलें, शेयर और शेड्यूल किए गए चेक अनुपलब्ध हैं।
pool-unlock = अनलॉक...
pool-unlock-title = अनलॉक { $name }
pool-unlock-body = वह पासफ़्रेज़ दर्ज करें जिसका उपयोग आप सरणी को अनरेड में प्रारंभ करने के लिए करते हैं। यह संग्रहित नहीं है.
pool-unlock-confirm = अनलॉक करें
pool-disk-missing-title = गुम डिस्क · { $serial }
pool-disk-missing = गुम: कनेक्ट नहीं हुआ या पता नहीं चला।
pool-disk-risk = { $name } की कोई दूसरी प्रति नहीं है जब तक कि इसे बदला न जाए।
pool-disk-risk-array = { $name } की फ़ाइलें प्रतिस्थापित होने तक अनुपलब्ध हैं; इसकी फ़ाइलें समता से पुनर्निर्मित की जाती हैं।
pool-size-locked = अनलॉक करने के बाद आकार दिखाया गया
pool-checks = चेकों
import-adopt-incomplete-title = सरणी की सभी डिस्क यहां नहीं हैं
pool-replace = प्रतिस्थापित करें…
pool-replace-title = डिस्क को { $name } में बदलें
pool-replace-intro = { $old } को प्रतिस्थापित किया जाएगा. पूल अपने डेटा को अन्य डिस्क से नई डिस्क पर कॉपी करता है।
pool-replace-intro-array = { $old } को प्रतिस्थापित किया जाएगा. इसकी फ़ाइलें समता से नई डिस्क पर पुनर्निर्मित की जाती हैं।
pool-replace-with = के साथ बदलें
pool-replace-no-disk = एक खाली डिस्क को कम से कम उतनी बड़ी मात्रा में कनेक्ट करें जितनी बड़ी डिस्क को वह प्रतिस्थापित करता है।
pool-replace-review = नई डिस्क मिटाएँ और बदलें?
pool-replace-confirm = मिटाएँ और बदलें
pool-replaced = { $name } में डिस्क को बदल दिया गया है
pool-degraded-unprotected = एक डिस्क गुम है
pool-degraded-unprotected-hint = यह पूल कोई प्रतियाँ या समता नहीं रखता है, इसलिए डिस्क का पुनर्निर्माण नहीं किया जा सकता है। इसकी फ़ाइलों तक पहुँचने के लिए इसे पुनः कनेक्ट करें।
check-scrub = मलना
check-sync = समता अद्यतन
check-schedule = { $check } शेड्यूल
check-schedule-daily = दैनिक
check-schedule-weekly = साप्ताहिक
check-schedule-monthly = महीने के
check-schedule-off = बंद
check-schedule-saved = शेड्यूल सहेजा गया
check-now = अब जांचें
check-started = शुरू कर दिया। यह बैकग्राउंड में चलता रहता है.
check-running = दौड़ना…
check-never = अभी तक नहीं चला
check-next = अगला { $when }
check-due-now = अभी बकाया है
check-due-days = in { $days ->
    [one]1 दिन
   *[other]{ $days } दिन
}
check-last-ok = अंतिम रन { $when }: कोई समस्या नहीं
check-last-repaired = अंतिम रन { $when }: क्षतिग्रस्त डेटा की मरम्मत की गई
check-last-failed = अंतिम रन { $when }: विफल
check-failed = विफल
check-repaired = मरम्मत
layout-single = एकल डिस्क
layout-mirror = आईना
layout-raidz1 = RAIDZ1
layout-raidz2 = RAIDZ2
layout-single-hint = कोई अतिरेक नहीं: यदि डिस्क विफल हो जाती है, तो इसकी फ़ाइलें खो जाती हैं।
layout-mirror-hint = प्रत्येक डिस्क में एक पूर्ण प्रतिलिपि होती है। एक डिस्क के विफल होने के अलावा सभी बच जाते हैं।
layout-raidz1-hint = एक डिस्क समता के लायक है। एक डिस्क विफल होने से बच जाती है।
layout-raidz2-hint = दो डिस्क की समानता। दो डिस्क विफल होने से बचे।
health-pool-online = स्वस्थ
health-pool-degraded = अपमानित
health-pool-faulted = गलती
health-pool-unavailable = अनुपलब्ध
health-pool-locked = बंद
dataset-new = नया डेटासेट
dataset-new-in = { $pool } में नया डेटासेट
dataset-name = नाम
dataset-hint = डेटासेट एक फ़ोल्डर है जिसमें अपने स्वयं के स्नैपशॉट होते हैं, जैसे मीडिया या फ़ोटो।
dataset-create-confirm = बनाएँ
dataset-created = डेटासेट { $name } बनाया गया

## Shares

shares-title = शेयरों
shares-description = फ़ोल्डर लोग अपने कंप्यूटर से \\{ $server } पर खोलते हैं। लोग अपने सर्वर खाते से साइन इन करते हैं, जब तक कि कोई शेयर किसी के लिए खुला न हो। NFS चिह्नित शेयर आपके द्वारा सूचीबद्ध कंप्यूटर से भी खोले जा सकते हैं।
shares-new = नया शेयर
shares-none = अभी तक कुछ भी साझा नहीं किया गया है
shares-none-hint = एक डेटासेट साझा करें ताकि लोग इसे अपने कंप्यूटर से खोल सकें।
shares-none-no-datasets = पहले एक पूल और एक डेटासेट बनाएं।
share-name = नाम
share-name-hint = नाम लोग नेटवर्क पर देखते हैं.
share-dataset = डेटासेट
share-access = इसे कौन खोल सकता है
share-access-for = { $user } के लिए प्रवेश
access-none = तक पहुँच नहीं
access-read = पढ़ें
access-write = पढ़ें और लिखें
share-nobody = अभी तक कोई नहीं
share-anyone = नेटवर्क पर कोई भी
share-anyone-badge = कोई भी
share-anyone-summary-read = कोई भी देख सकता है
share-anyone-summary-write = कोई भी संपादित कर सकता है
share-anyone-warning-read = आपके नेटवर्क पर कोई भी व्यक्ति बिना पासवर्ड के इन फ़ाइलों को खोल और कॉपी कर सकता है। कुछ Windows पीसी पासवर्ड-मुक्त शेयरों से इनकार करते हैं; एक शेयर पासवर्ड अभी भी वहां काम करता है।
share-anyone-warning-write = आपके नेटवर्क पर कोई भी व्यक्ति इन फ़ाइलों को बिना पासवर्ड के बदल सकता है या हटा सकता है, जिसमें विज़िटर का फ़ोन भी शामिल है। स्नैपशॉट आपको फ़ाइलें वापस पाने की सुविधा देते हैं।
plan-guest-read = आपके नेटवर्क पर कोई भी इस शेयर को बिना पासवर्ड के पढ़ सकता है।
plan-guest-write = आपके नेटवर्क पर कोई भी व्यक्ति बिना पासवर्ड के इस शेयर में फ़ाइलें बदल और हटा सकता है।
share-access-summary-read = { $user } देख सकते हैं
share-access-summary-write = { $user } संपादित कर सकता है
share-read-only = केवल पढ़ने योग्य
share-edit = साझा करें{ $name }
share-save = सहेजें
share-saved = साझा करें { $name } सहेजा गया
share-remove = साझा करना बंद
share-remove-title = { $name } साझा करना बंद करें?
share-removed = { $name } अब साझा नहीं किया जाता
share-tm = टाइम मशीन बैकअप के लिए उपयोग करें
share-tm-badge = टाइम मशीन
share-tm-no-writer = कम से कम एक व्यक्ति को पढ़ने और लिखने का मौका दें ताकि वे बैकअप ले सकें।
share-tm-hint = आपके नेटवर्क पर Mac इस शेयर को टाइम मशीन सेटिंग्स में पाते हैं। जो लोग इस शेयर को संपादित कर सकते हैं वे इसका बैकअप ले सकते हैं और एक-दूसरे के बैकअप देख सकते हैं, इसलिए प्रत्येक मैक पर एन्क्रिप्ट बैकअप चालू करें।
share-tm-limit = सभी बैकअप के लिए स्थान (GB)
share-tm-limit-hint = संपूर्ण शेयर का उपयोग करने के लिए खाली छोड़ दें. टाइम मशीन भर जाने पर पुराने बैकअप हटा देती है।
share-tm-limit-invalid = कम से कम 10 की पूर्ण संख्या का उपयोग करें, या इसे खाली छोड़ दें
share-nfs = NFS पर भी साझा करें
share-nfs-badge = NFS
share-nfs-summary = NFS: { $clients }
share-nfs-clients = कंप्यूटर जो इसे माउंट कर सकते हैं
share-nfs-clients-hint = एक या अधिक पते रिक्त स्थान से अलग किये गये। 192.168.1.0/24 का अर्थ है 192.168.1.1 से 192.168.1.254 तक प्रत्येक डिवाइस।
share-nfs-clients-invalid = 192.168.1.20 या 192.168.1.0/24 जैसे पते या नेटवर्क का उपयोग करें। इंटरनेट पर प्रत्येक पते के साथ साझा करने की अनुमति नहीं है।
share-nfs-read-only = NFS पर केवल-पढ़ें
share-nfs-warning = NFS के पास कोई पासवर्ड नहीं है और ऊपर सूचीबद्ध लोगों को अनदेखा करता है। इन पतों पर प्रत्येक डिवाइस, जिसमें आपके Wi-Fi पर अतिथि भी शामिल हैं, शेयर खोल सकते हैं और इसकी फ़ाइलें बदल सकते हैं, जब तक कि NFS पर केवल पढ़ने के लिए चालू न हो। NFS पर लिखी गई फ़ाइलें शेयर समूह की हैं, किसी व्यक्ति की नहीं।
share-nfs-mount = Linux कंप्यूटर पर, इसे इसके साथ माउंट करें:
## Snapshots

snapshots-title = स्नैपशॉट्स
snapshots-description = स्नैपशॉट डेटासेट के पुराने संस्करणों को रखते हैं, इसलिए हटाई गई या बदली गई फ़ाइलों को वापस लाया जा सकता है।
snapshots-dataset = डेटासेट
snapshots-no-datasets = इसका स्नैपशॉट लेने के लिए एक डेटासेट बनाएं।
snapshots-schedule = अनुसूची
snapshots-schedule-hint = सर्वर के स्थानीय घंटों और दिनों पर स्वचालित रूप से लिया गया; सबसे पुराने हटा दिए जाते हैं जब आपकी क्षमता से अधिक हो जाते हैं।
snapshots-schedule-for = { $dataset } के स्नैपशॉट
snapshots-change = परिवर्तन
snapshots-off = कोई स्वचालित स्नैपशॉट नहीं
snapshots-keep-hint = प्रत्येक को कितने रखने हैं. 0 उस प्रकार को बंद कर देता है और उसके स्वचालित स्नैपशॉट को हटा देता है।
snapshots-save = सहेजें
snapshots-saved = शेड्यूल सहेजा गया
snapshots-list = { $count ->
    [one]1 स्नैपशॉट
   *[other]{ $count } स्नैपशॉट
}
snapshots-none = अभी तक कोई स्नैपशॉट नहीं
snapshots-latest = नवीनतम { $count } दिखाया जा रहा है
snapshots-unavailable = स्नैपशॉट उपलब्ध नहीं हैं
keep-hourly = { $count } प्रति घंटा
keep-daily = { $count } प्रतिदिन
keep-weekly = { $count } साप्ताहिक
keep-monthly = { $count } मासिक
kind-label-hourly = प्रति घंटा
kind-label-daily = दैनिक
kind-label-weekly = साप्ताहिक
kind-label-monthly = महीने के
snapshot-manual = नियमावली
snapshot-take = आशुचित्र लें
snapshot-take-confirm = आशुचित्र लें
snapshot-name = नाम
snapshot-name-hint = जैसे कि पहले-सफाई. मैन्युअल स्नैपशॉट कभी भी स्वचालित रूप से नहीं निकाले जाते।
snapshot-taken = स्नैपशॉट { $name } लिया गया

## Import

import-title = डिस्क आयात करें
import-description = अनरेड, ट्रूएनएएस या प्रॉक्समॉक्स से डिस्क। रीड-ओनली आयात करने से उन पर कुछ भी परिवर्तन नहीं होता है, इसलिए आप उन्हें किसी भी समय पुराने सिस्टम में वापस रख सकते हैं। एक अनरेड ऐरे को भी अपनाया जा सकता है, इसलिए आप इसे यहां लिख सकते हैं।
import-none = आयात करने के लिए कुछ भी नहीं
import-none-hint = किसी अन्य सिस्टम की डिस्क कनेक्ट करें और वे यहां दिखाई देंगी।
import-unraid-found = अनरेड सरणी { $name }
import-lvm-found = प्रॉक्समॉक्स स्टोरेज { $name } (LVM)
import-zfs-found = ZFS पूल { $name }
import-counts = { $data ->
    [one]1 डेटा डिस्क
   *[other]{ $data } डेटा डिस्क
}{ $missing ->
    [0] {""}
   *[other]{" ("}{ $missing } लापता{")"}
}{ $untouched ->
    [0] {""}
    [one]{" · 1 पैरिटी डिस्क"}
   *[other]{" · "}{ $untouched } पैरिटी डिस्क
}{ $gone ->
    [0] {""}
    [one]{" · 1 पैरिटी डिस्क (कनेक्टेड नहीं)"}
   *[other]{" · "}{ $gone } पैरिटी डिस्क (कनेक्टेड नहीं)
}
import-untouched = अछूता छोड़ दिया
import-read-only = केवल पढ़ने योग्य
import-shared-as = { $shares } के रूप में केवल पढ़ने के लिए साझा किया गया
import-show = केवल-पढ़ने के लिए आयात करें
import-show-title = आयात { $name } केवल पढ़ने के लिए?
import-shown = { $name } ने केवल-पढ़ने के लिए आयात किया
import-release = आयात करना बंद करो
import-release-title = { $name } आयात करना बंद करें?
import-released = { $name } अब आयात नहीं किया जाता है
import-note-last-used-by = अंतिम बार { $value } द्वारा उपयोग किया गया
import-note-parity-untouched = रीड-ओनली आयात करने से पैरिटी डिस्क अछूती रह जाती है, इसलिए सरणी अनरेड के लिए वैध रहती है।
import-note-flash-shares = फ़्लैश ड्राइव शेयरों को { $value } सूचीबद्ध करता है।
import-note-incomplete = पूल के सभी डिस्क जुड़े हुए नहीं हैं।
import-note-pool-state = ZFS पूल को { $value } के रूप में रिपोर्ट करता है।
import-note-unsupported-features = पूल ZFS सुविधाओं का उपयोग करता है जो यह सर्वर अभी तक समर्थित नहीं है।
import-note-name-taken = इस सर्वर में पहले से ही { $value } नाम का एक पूल है।
import-note-zfs-status = { $value }
import-note-lvm-volumes = प्रत्येक वॉल्यूम अपना स्वयं का रीड-ओनली शेयर बन जाता है: रूट स्वयं प्रॉक्समॉक्स सिस्टम है, और प्रति वीएम या कंटेनर डिस्क में एक होता है। Vm-101 में संख्या Proxmox में VM का ID है; भाग 2 इसका दूसरा विभाजन है।
import-note-system-pool = यह TrueNAS की अपनी सिस्टम डिस्क है, आपकी फ़ाइलें नहीं। आपकी फ़ाइलें अन्य पूलों पर हैं, इसलिए आपको आमतौर पर इसे आयात करने की आवश्यकता नहीं है।
import-note-missing-disks = सरणी से गायब: { $value }
import-adopt = पढ़ना-लिखना अपनाएं...
import-adopt-title = { $name } पढ़ें-लिखें को अपनाएं
import-adopt-intro = रीड-ओनली आयात के विपरीत, यह सर्वर सरणी को लिखता है: इसकी डेटा डिस्क एक पूल बन जाती है और प्रत्येक शीर्ष-स्तरीय फ़ोल्डर एक शेयर बन जाता है। फ़ाइलें जहां थीं वहीं रुक गईं. जब तक आप इसे स्थापित नहीं करते तब तक कोई समानता नहीं है।
import-adopt-unwell = { $disks }{ $count ->
    [one]त्रुटियों की रिपोर्ट कर रहा है.
   *[other]त्रुटियाँ बता रहे हैं.
}समता के बिना, एक विफल डिस्क उस पर मौजूद फ़ाइलें खो देती है। पहले उन्हें कहीं और कॉपी करें, या अपनाने के तुरंत बाद समता स्थापित करें।
import-adopt-review = सरणी को { $name } के रूप में अपनाएं?
import-adopt-confirm = गोद लेना
import-adopted = सरणी अब पूल है { $name }
import-missing = गुम
import-not-connected = जुड़े नहीं हैं
import-dataset-locked = एन्क्रिप्टेड · लॉक किया गया. जब तक आप इसे अनलॉक नहीं करते, इसकी फ़ाइलें दिखाई नहीं देतीं।
import-dataset-locked-children = एन्क्रिप्टेड · लॉक किया गया. इसकी फ़ाइलें और{ $children ->
    [one]अंदर डेटासेट
   *[other]अंदर { $children } डेटासेट
}जब तक आप इसे अनलॉक नहीं करते, तब तक नहीं दिखाया जाता।
import-dataset-unlock = अनलॉक...
import-dataset-unlock-title = अनलॉक { $name }
import-dataset-unlock-passphrase = इस डेटासेट के लिए आपके द्वारा निर्धारित पासफ़्रेज़ दर्ज करें। इसकी फ़ाइलें केवल पढ़ने योग्य शेयर बन जाती हैं; डिस्क पर कुछ भी नहीं बदलता. पासफ़्रेज़ संग्रहीत नहीं है, इसलिए सर्वर पुनरारंभ होने के बाद आप इसे फिर से दर्ज करेंगे।
import-dataset-unlock-key = यह डेटासेट एक जेनरेट की गई कुंजी का उपयोग करता है। वह कुंजी फ़ाइल चुनें जिसे आपने TrueNAS (डेटासेट > निर्यात कुंजी) से निर्यात किया है, या कुंजी पेस्ट करें (64 अक्षर, 0-9 और ए-एफ)। इसकी फ़ाइलें केवल पढ़ने योग्य शेयर बन जाती हैं; डिस्क पर कुछ भी नहीं बदलता. कुंजी संग्रहीत नहीं है, इसलिए सर्वर पुनरारंभ होने के बाद आप इसे फिर से दर्ज करेंगे।
unlock-key = चाबी
unlock-key-file = कुंजी फ़ाइल चुनें...
unlock-key-file-wrong = इस फ़ाइल में { $name } के लिए कोई कुंजी नहीं है।
unlock-key-file-unreadable = यह फ़ाइल TrueNAS कुंजी फ़ाइल नहीं है.
unlock-key-file-chosen = { $name } से
unlock-key-hint = 64 अक्षर, 0-9 और ए-एफ
unlock-dataset-passphrase-hint = केस-संवेदी, कम से कम 8 अक्षर
import-system-badge = ट्रूएनएएस प्रणाली
import-missing-parity = पैरिटी डिस्क, कनेक्टेड नहीं. आयात करने या अपनाने की आवश्यकता नहीं है।
import-unusable = प्रयोग करने योग्य नहीं
import-missing-missing = सरणी के कॉन्फ़िगरेशन में नामित लेकिन कनेक्टेड नहीं।
import-missing-zfs = ZFS को धारण करता है, जिसे अपनाया गया ऐरे उपयोग नहीं कर सकता।
import-missing-reiserfs = ReiserFS को होल्ड करता है, जिसे यह सर्वर पढ़ नहीं सकता।
import-missing-unrecognised = इसकी सामग्री पहचानी नहीं गई है{ $detail ->
    [none] .
   *[other]: { $detail }.
}
import-adopt-incomplete = प्रत्येक डिस्क को एरे के कॉन्फ़िगरेशन नामों को अपनाने की आवश्यकता होती है। गुम डिस्क को कनेक्ट करें, या अन्य फ़ाइलों को देखने के लिए रीड-ओनली आयात करें।
import-encrypted = एन्क्रिप्टेड डिस्क
import-encrypted-hint = ताला लगा दिया। आपसे अनरेड पासफ़्रेज़ मांगा जाएगा.
import-unlocked-read-only = केवल पढ़ने के लिए अनलॉक किया गया
import-unlocked-read-write = गोद लेने के लिए अनलॉक किया गया
import-lock = लॉक करें
import-locked = डिस्क फिर से लॉक हो गई हैं
import-unlock = अनलॉक करें
import-unlock-title = अनलॉक { $name }
import-unlock-import = वह पासफ़्रेज़ दर्ज करें जिसका उपयोग आप सरणी को अनरेड में प्रारंभ करने के लिए करते हैं। डिस्क केवल पढ़ने के लिए खोली जाती हैं; उन पर कुछ भी नहीं बदलता. पासफ़्रेज़ संग्रहीत नहीं है. मुख्य फ़ाइलें अभी समर्थित नहीं हैं.
import-unlock-adopt = वह पासफ़्रेज़ दर्ज करें जिसका उपयोग आप सरणी को अनरेड में प्रारंभ करने के लिए करते हैं। गोद लेने के लिए डिस्क को रीड-राइट खोला जाता है। पासफ़्रेज़ संग्रहीत नहीं है, इसलिए आप प्रत्येक पुनरारंभ के बाद इसे फिर से दर्ज करेंगे। मुख्य फ़ाइलें अभी समर्थित नहीं हैं.
unlock-passphrase = पासफ़्रेज़
unlock-passphrase-hint = केस-संवेदी, ठीक वैसे ही जैसे आप इसे अनरेड में दर्ज करते हैं
plan-missing-disks = { $count ->
    [one]{ $disks } गायब है या प्रयोग करने योग्य नहीं है, इसलिए इसकी फ़ाइलें दिखाई नहीं देंगी।
   *[other]{ $disks } गायब हैं या उपयोग करने योग्य नहीं हैं, इसलिए उनकी फ़ाइलें दिखाई नहीं देंगी।
}

## Users

users-title = उपयोगकर्ताओं
users-description = आपका खाता, और हर कोई जो इस सर्वर का उपयोग कर सकता है।
users-everyone = सब लोग
users-add = नए उपयोगकर्ता
user-name = नाम
user-role = भूमिका
user-password = पासवर्ड
user-password-hint = कम से कम 12 अक्षर
user-password-title = { $name } के लिए पासवर्ड सेट करें
user-password-save = सांकेतिक शब्द लगना
user-password-set = { $name } के लिए पासवर्ड सेट करें
user-remove = हटाएँ
user-remove-title = { $name } हटाएं?
user-remove-body = वे अब साइन इन नहीं कर सकते या शेयर नहीं खोल सकते। उनकी फाइलें रुकी रहती हैं.
user-added = { $name } जोड़ा गया
user-removed = { $name } हटा दिया गया
user-you = आप
role-admin = प्रशासक
role-member = सदस्य
snapshot-auto-hourly = प्रति घंटा स्नैपशॉट
snapshot-auto-daily = दैनिक स्नैपशॉट
snapshot-auto-weekly = साप्ताहिक स्नैपशॉट
snapshot-auto-monthly = मासिक स्नैपशॉट

## Account and share passwords

nav-account = खाता
account-title = खाता
account-description = आपका साइन-इन, दो-चरणीय साइन-इन और पासवर्ड साझा करें।
account-shares-title = शेयरों
account-yours = आपका खाता
account-signed-in = अभी साइन इन किया गया है
account-password-hint = इस डैशबोर्ड में साइन इन करने के लिए
account-password-title = अपना साइन-इन पासवर्ड बदलें
account-password-current = वर्तमान पासवर्ड
account-password-new = नया पासवर्ड
account-password-sessions = आप यहां साइन इन रहें. आपके साइन आउट होते ही हर दूसरे ब्राउज़र और डिवाइस पर साइन इन हो जाता है।
account-password-changed = साइन-इन पासवर्ड बदल गया
account-totp = दो-चरणीय साइन-इन
account-totp-hint = साइन-इन आपके फ़ोन पर एक प्रमाणक ऐप से एक कोड भी मांगता है
account-totp-on-badge = चालू
account-totp-off-badge = बंद
account-totp-short = दो-चरणीय साइन-इन
account-totp-turn-on = चालू करो
account-totp-turn-off = बंद करें
account-totp-on-title = दो-चरणीय साइन-इन चालू करें
account-totp-scan = इस कोड को ऑथेंटिकेटर ऐप से स्कैन करें, फिर दिखाई देने वाला छह अंकों का कोड दर्ज करें।
account-totp-qr = आपके प्रमाणक ऐप के लिए QR code
account-totp-manual = या ऐप में यह कुंजी टाइप करें:
account-totp-codes-title = अपने पुनर्प्राप्ति कोड सहेजें
account-totp-codes-body = यदि आप अपना फ़ोन खो देते हैं तो प्रत्येक कोड आपको एक बार साइन इन करता है। उन्हें कहीं सुरक्षित रखें: वे केवल अभी दिखाए गए हैं।
account-totp-codes-saved = मैंने उन्हें बचा लिया
account-totp-off-title = दो-चरणीय साइन-इन बंद करें?
account-totp-off-body = अपने प्रमाणक ऐप से एक कोड दर्ज करें। साइन-इन फिर केवल आपका पासवर्ड मांगता है।
account-totp-off-done = दो-चरणीय साइन-इन बंद कर दिया गया
share-password = साझा पासवर्ड
share-password-why = शेयर एक अलग पासवर्ड का उपयोग करते हैं, क्योंकि फ़ाइल साझाकरण इसे आपके साइन-इन पासवर्ड की तुलना में कम सुरक्षित रूप से संग्रहीत करता है।
share-password-none = सेट नहीं · शेयर नहीं खोल सकते
share-password-none-short = कोई शेयर पासवर्ड नहीं
share-password-set = सेट · उन शेयरों को खोलता है जिन तक उनकी पहुंच है
share-password-set-self = सेट · उन शेयरों के लिए जिन्हें आप खोल सकते हैं
share-password-generate = उत्पन्न
share-password-choose = चुनना…
share-password-choose-title = एक शेयर पासवर्ड चुनें
share-password-save = सहेजें
share-password-turn-off = बंद करें
share-password-generated-title = नया शेयर पासवर्ड
share-password-generated-body = जब आपका कंप्यूटर किसी शेयर में साइन इन करने के लिए कहे तो इस पासवर्ड का उपयोग { $name } नाम से करें। यह अभी ही दिखाया गया है।
share-password-copy = कॉपी करें
share-password-copied = कॉपी किया गया
share-password-copy-failed = यहाँ नकल उपलब्ध नहीं है; इसके बजाय पासवर्ड चुनें.
share-password-done = पूर्ण
share-password-saved = साझा पासवर्ड सहेजा गया
share-password-removed = शेयर पहुंच बंद कर दी गई
share-password-failed = शेयर पासवर्ड नहीं बदला गया

## Settings and time zone

nav-settings = सेटिंग्स
settings-title = सेटिंग्स
settings-description = संपूर्ण सर्वर के लिए सेटिंग्स.
settings-unavailable = सेटिंग्स अनुपलब्ध हैं
settings-time-zone = समय क्षेत्र
settings-time-zone-hint = दैनिक, साप्ताहिक और मासिक स्नैपशॉट इस क्षेत्र के दिनों का अनुसरण करते हैं, जिसमें डेलाइट-सेविंग परिवर्तन भी शामिल हैं।
settings-time-zone-saved = समय क्षेत्र { $zone } पर सेट किया गया
settings-time-zone-failed = समय क्षेत्र नहीं बदला गया
setup-time-zone = समय क्षेत्र
setup-time-zone-hint = स्नैपशॉट शेड्यूल इस क्षेत्र के दिनों का अनुसरण करते हैं। आप इसे बाद में सेटिंग में बदल सकते हैं.

## Apps

nav-apps = ऐप्स
apps-title = ऐप्स
apps-description = enzimOS सर्वर के लिए ऐप्स की समीक्षा की गई और उसके साथ इंस्टॉल किया गया। प्रत्येक अपने आप चलता है, केवल भंडारण और पहुंच के साथ यह आपके इंस्टॉल करने से पहले दिखाता है।
apps-store = स्टोर
apps-installed = { $count ->
    [0]स्थापित
   *[other]स्थापित ({ $count })
}
apps-search = ऐप्स खोजें
apps-no-match = कोई ऐप मेल नहीं खाता
apps-catalogue-problem = कैटलॉग को ताज़ा नहीं किया जा सका; आखिरी दिखा रहा हूँ
apps-need-pool = पहले एक पूल बनाएं
apps-need-pool-hint = प्रत्येक ऐप अपने डेटा को पूल में अपने डेटासेट में रखता है, ताकि अपडेट से पहले इसे स्नैपशॉट किया जा सके।
apps-badge-installed = स्थापित
apps-badge-ai = AI का उपयोग करता है
apps-badge-gpu-required = GPU की आवश्यकता है
apps-none-installed = अभी तक कोई ऐप्स नहीं
apps-none-installed-hint = स्टोर से एक इंस्टॉल करें.
apps-update-available = { $version } उपलब्ध
apps-status-running = चल रहा है
apps-status-starting = प्रारंभ
apps-status-unhealthy = जवाब नहीं दे रहे
apps-status-stopped = रोका गया
apps-open = खोलें
apps-version-licence = संस्करण { $version } · { $licence }
apps-it-may = यह क्या कर सकता है
apps-homepage = प्रोजेक्ट वेबसाइट
apps-manual-migrations = इस ऐप के अपडेट इसके डेटाबेस को बदल सकते हैं, इसलिए वे कभी भी स्वचालित रूप से इंस्टॉल नहीं होते हैं। सबसे पहले इसका डेटा स्नैपशॉट किया जाता है.
apps-install = इंस्टॉल करें
apps-install-title = { $name } स्थापित करें
apps-install-review = { $name } स्थापित करें?
apps-installed-toast = { $name } स्थापित है
apps-pool = इसके डेटा के लिए पूल
apps-pool-hint = ऐप का अपना डेटासेट यहां बनाया जाता है और हर अपडेट से पहले स्नैपशॉट किया जाता है।
apps-share-rw = ऐप इस शेयर में फ़ाइलों को पढ़ और बदल सकता है।
apps-share-ro = ऐप केवल इस शेयर को पढ़ सकता है।
apps-share-read-only = { $name } (केवल पढ़ने के लिए)
apps-share-missing = पहले "{ $label }" के लिए एक शेयर बनाएं।
apps-restore-queued = अपनी सेटिंग्स पुनर्स्थापित करने के बाद पुनः इंस्टॉल करना
apps-restore-failed = { $reason }
apps-restore-why-download = इसे डाउनलोड या प्रारंभ नहीं किया जा सका
apps-restore-why-pool = इसका डेटा पुनर्स्थापित पूल पर नहीं है
apps-restore-why-policy = यह अब स्टोर के नियमों को पूरा नहीं करता है
apps-restore-why-gone = यह अब स्टोर में नहीं है
apps-restore-why-port = इसका वेब पोर्ट ले लिया गया है
apps-restore-why-gpu = इसे GPU की आवश्यकता है जो इस सर्वर में नहीं है
apps-restore-why-other = कुछ गलत हो गया
apps-restore-kept = पुनर्स्थापना ने आपका ऐप डेटा नहीं हटाया है।
apps-restore-kept-pool = इस ऐप का डेटा रखने वाले पूल को कनेक्ट करें और आयात करें, फिर पुनः प्रयास करें।
apps-restore-section = आपकी सेटिंग बैकअप से
apps-restore-retry-ask = पुनः प्रयास करें…
apps-restore-failed-title = { $name } दोबारा स्थापित नहीं किया जा सका
apps-restore-failed-because = { $reason }.
apps-restore-details = विवरण
apps-restore-retry = फिर कोशिश करें
apps-restore-retry-title = { $name } फिर से स्थापित करें?
apps-restore-retry-done = { $name } फिर से स्थापित किया गया है
apps-badge-restoring = स्थापित कर रहा है
apps-badge-restore-failed = इंस्टॉल नहीं किया जा सका
apps-gpu = GPU का प्रयोग करें
apps-gpu-hint = तेज़ वीडियो और फ़ोटो प्रोसेसिंग.
apps-gpu-none = इस सर्वर में कोई GPU नहीं है जिसका उपयोग ऐप कर सकता है।
apps-coral = कोरल टीपीयू का प्रयोग करें
apps-coral-hint = संलग्न कोरल USB या PCIe TPU के माध्यम से हार्डवेयर ऑब्जेक्ट का पता लगाना।
apps-coral-none = इस सर्वर से कोई कोरल टीपीयू जुड़ा नहीं है।
apps-macvlan-address = वैकल्पिक समर्पित LAN IP (एंज़िमोस-लैन मैकवलन)
apps-macvlan-hint = पृथक ब्रिज मोड के लिए खाली छोड़ दें। आरक्षित IPv4 पता दर्ज करने से सभी कंटेनर श्रोता बिना होस्ट नेटवर्किंग के सीधे आपके LAN पर आ जाते हैं।
apps-manage-meta = संस्करण { $version } · डेटा { $dataset } में
apps-update = अपडेट
apps-update-to = { $version } पर अपडेट करें
apps-update-expands = नए संस्करण को इसकी भी अनुमति होगी:
apps-update-snapshot = इसका डेटा पहले स्नैपशॉट किया जाता है; यदि नया संस्करण प्रारंभ नहीं होता है, तो पुराना अपने डेटा के साथ वापस आ जाता है।
apps-update-title = अपडेट करें { $name }?
apps-updated = { $name } अद्यतन किया गया है
apps-start = प्रारंभ करें
apps-stop = रोकें
apps-restart = पुनः आरंभ करें
apps-start-title = { $name } प्रारंभ करें?
apps-stop-title = { $name } रोकें?
apps-restart-title = { $name } को पुनः प्रारंभ करें?
apps-start-done = { $name } प्रारंभ हुआ
apps-stop-done = { $name } रुक गया
apps-restart-done = { $name } पुनः प्रारंभ हुआ
apps-categories = श्रेणियाँ
apps-category-all = सभी
apps-category-ai = AI
apps-category-backup = बैकअप
apps-category-development = विकास
apps-category-documents = दस्तावेज़
apps-category-files = फ़ाइलें
apps-category-home = स्मार्ट घर
apps-category-media = मिडिया
apps-category-monitoring = निगरानी
apps-category-music = संगीत
apps-category-network = नेटवर्क
apps-category-passwords = पासवर्ड
apps-category-photos = फ़ोटो
apps-category-productivity = उत्पादकता
apps-category-security = सुरक्षा
apps-screenshots = स्क्रीनशॉट
apps-screenshot-n = { $name } स्क्रीनशॉट { $n }
apps-screenshot-previous = पिछला
apps-screenshot-next = अगला
apps-settings = सेटिंग्स
apps-settings-title = { $name } सेटिंग्स
apps-settings-hint = इसके द्वारा उपयोग किए जाने वाले शेयर चुनें. इसका अपना डेटा { $dataset } में रहता है.
apps-settings-none = इस ऐप में बदलने के लिए कोई सेटिंग नहीं है.
apps-settings-confirm = सहेजें और पुनः आरंभ करें
apps-settings-done = { $name } अपनी नई सेटिंग्स के साथ पुनः प्रारंभ हुआ
step-app-configure = इसकी सेटिंग सहेजी जा रही है...
plan-step-app-configure = नई सेटिंग्स सहेजें
plan-app-changes = परिवर्तन
plan-app-share-change = { $label }: { $from } → { $to }
plan-app-gpu-on = GPU का प्रयोग करें
plan-app-gpu-off = GPU का उपयोग बंद करें
apps-logs = लॉग्स
apps-version = संस्करण { $version }
apps-licence = लाइसेंस: { $licence }
apps-manage = प्रबंधित करना
capability-net-bind-service = मानक नेटवर्क पोर्ट का उपयोग करें
capability-net-admin = नेटवर्क सेटिंग बदलें
capability-net-raw = कच्चा नेटवर्क ट्रैफ़िक भेजें
capability-net-broadcast = नेटवर्क पर प्रसारण भेजें
capability-sys-admin = सिस्टम का प्रशासन करें
capability-chown = बदलें कि इसकी फ़ाइलों का स्वामी कौन है
capability-dac-override = जिस भी फाइल तक यह पहुंच सके उसे खोलें
capability-fowner = किसी फ़ाइल की अनुमतियाँ बदलें
capability-setuid = किसी अन्य उपयोगकर्ता पर स्विच करें
capability-setgid = दूसरे समूह में स्विच करें
capability-sys-nice = उच्च प्राथमिकता पर चलाएँ
capability-kill = अन्य प्रक्रियाएं रोकें
apps-logs-title = { $name } लॉग
apps-logs-empty = अभी तक कुछ भी लॉग नहीं किया गया.
apps-remove = हटाएँ
apps-remove-title = { $name } हटाएं?
apps-removed = { $name } हटा दिया गया है
apps-keep-data = इसका डेटा रखें
apps-keep-data-hint = { $dataset } रहता है, इसलिए पुनः इंस्टॉल करने पर इसका उपयोग किया जा सकता है।
permission-storage-share-ro = "{ $label }" के लिए आपके द्वारा चुना गया शेयर पढ़ें
permission-storage-share-rw = "{ $label }" के लिए आपके द्वारा चुने गए शेयर को पढ़ें और बदलें
permission-storage-data-rw = "{ $label }" को अपने डेटासेट में रखें
permission-storage-data-ro = “{ $label }” पढ़ें
permission-gpu-optional = यदि आप इसकी अनुमति देते हैं, तो GPU का उपयोग करें
permission-gpu-required = GPU का प्रयोग करें
permission-coral-optional = यदि आप अनुमति देते हैं तो संलग्न कोरल USB/PCIe TPU का उपयोग करें
permission-coral-required = संलग्न कोरल USB/PCIe TPU का उपयोग करें
permission-host-network = डिवाइस ढूंढने के लिए सीधे सर्वर के नेटवर्क का उपयोग करें
permission-macvlan = होस्ट नेटवर्किंग के बिना स्थानीय डिवाइस खोज के लिए एंजाइमोस-लैन (मैकवलान) पर वैकल्पिक समर्पित LAN पता
permission-lan-ports = आपके घरेलू नेटवर्क पर उपकरणों द्वारा पाया जा सकता है (पोर्ट { $ports })
permission-capabilities = इन सिस्टम विशेषाधिकारों का उपयोग करें: { $capabilities }
permission-ai = सर्वर के AI का उपयोग करें
plan-app-version = संस्करण
plan-app-web = वेब पते
plan-app-share-ro = शेयर { $share } को "{ $label }" के रूप में पढ़ें
plan-app-share-rw = शेयर { $share } को "{ $label }" के रूप में पढ़ें और बदलें
plan-app-data = "{ $label }" को अपने डेटासेट में रखें, { $dataset }
plan-app-images = { $count ->
    [one]छवि
   *[other]छवियाँ ({ $count })
}
plan-app-host-network = यह सीधे सर्वर के नेटवर्क का उपयोग करता है। समीक्षित कारण: { $reason }
plan-app-expansions = नए संस्करण को इसकी भी अनुमति होगी:
plan-app-migrations = यह अपडेट ऐप के डेटाबेस को बदल सकता है. सबसे पहले इसका डेटा स्नैपशॉट किया जाता है.
plan-app-delete-data = { $dataset } में इसका डेटा इसके स्नैपशॉट के साथ हटा दिया गया है।
plan-app-keep-data = इसका डाटा { $dataset } में रखा जाता है।
plan-step-app-dataset = इसका डेटासेट बनाएं
plan-step-app-pull = इसे डाउनलोड करें
plan-step-app-start = इसे शुरू करें
plan-step-app-health = जांचें कि यह प्रारंभ हो गया है
plan-step-app-snapshot = इसका डेटा स्नैपशॉट करें
plan-step-app-rollback-on-failure = यदि यह उत्तर नहीं देता है, तो वर्तमान संस्करण और उसके डेटा पर वापस जाएँ
plan-step-app-stop = इसे रोक
plan-step-app-keep-data = इसका डेटा रखें
plan-step-app-delete-data = इसका डेटा हटाएं
step-checking = जाँच हो रही है...
step-app-dataset = इसका डेटासेट बनाया जा रहा है...
step-app-pull = डाउनलोड हो रहा है...
step-app-start = शुरू हो रहा है...
step-app-health = इसके उत्तर की प्रतीक्षा है...
step-app-snapshot = इसके डेटा का स्नैपशॉट लिया जा रहा है...
step-app-rollback = इसने उत्तर नहीं दिया; वापस जा रहा हूँ...
step-app-stop = रुक रहा हूँ...
step-app-delete-data = इसका डेटा हटाया जा रहा है...
share-password-none-self = सेट नहीं · आप शेयर नहीं खोल सकते
share-password-change = परिवर्तन…
share-password-change-title = शेयर पासवर्ड बदलें
share-password-change-body = जिन कंप्यूटरों ने वर्तमान शेयर पासवर्ड सहेजा है, उन्हें नए पासवर्ड की आवश्यकता होगी।
share-password-off-title = { $name } के लिए शेयर एक्सेस बंद करें?
share-password-off-body = वर्तमान शेयर पासवर्ड का उपयोग करने वाले कंप्यूटर अब शेयर नहीं खोल सकते।
user-sign-in-password = साइन-इन पासवर्ड
user-sign-in-password-hint = डैशबोर्ड के लिए. इस खाते का प्रत्येक सत्र समाप्त होता है.
user-change = परिवर्तन…
apps-badge-update = अपडेट उपलब्ध
apps-update-allow = अनुमति दें और अपडेट करें
apps-create-pool = एक पूल बनाएं
plan-app-allowed = इसकी अनुमति दी जायेगी
expansion-storage = नये भंडारण का उपयोग करें "{ $key }"
expansion-storage-access = "{ $key }" के साथ यह क्या कर सकता है इसे बदलें

## Devices and pairing
nav-devices = डिवाइस
devices-title = डिवाइस
devices-description = कंप्यूटर { $server } के साथ युग्मित हैं। किसी कंप्यूटर को उसकी सेटिंग्स › सर्वर पेज से जोड़ें।
devices-unavailable = उपकरण उपलब्ध नहीं हैं
devices-list-title = युग्मित उपकरण
devices-none = कोई युग्मित कंप्यूटर नहीं
devices-none-hint = enzimOS कंप्यूटर पर, सेटिंग्स › सर्वर खोलें और { $server } चुनें।
devices-backups-title = बैकअप
devices-backups-kept = बैकअप { $dataset } में रखे जाते हैं
devices-backups-kept-hint = प्रत्येक कंप्यूटर का बैकअप कंप्यूटर पर एन्क्रिप्टेड होता है। सर्वर दो सप्ताह तक उनके दैनिक स्नैपशॉट रखता है।
devices-backups-none = युग्मित कंप्यूटर अभी तक बैकअप नहीं ले सकते
devices-backups-none-hint = उनके एन्क्रिप्टेड बैकअप को चालू रखने के लिए एक पूल चुनें।
devices-backups-no-pool = पहले एक पूल बनाएं; बैकअप एक पर रखे जाते हैं।
devices-backups-set-up = पूल चुनें...
devices-backups-set-up-title = पूल पर बैकअप रखें
devices-backups-set-up-body = युग्मित कंप्यूटर इस पूल पर एक नए डेटासेट का बैकअप लेते हैं। उनके बैकअप प्रत्येक कंप्यूटर पर एन्क्रिप्टेड होते हैं, इसलिए सर्वर उन्हें पढ़ नहीं सकता है।
devices-backups-pool = पूल
devices-backups-set-up-confirm = बैकअप सेट करें
devices-backups-ready = युग्मित कंप्यूटर अब बैकअप ले सकते हैं
device-feature-backups = बैकअप
device-feature-ai = AI
device-feature-files = फ़ाइलें
device-feature-notifications = सूचनाएँ
device-seen = देखा { $when }
device-paired = युग्मित { $when }
device-backups = बैकअप { $used } का उपयोग करते हैं
device-backups-of = बैकअप { $quota } में से { $used } का उपयोग करते हैं
device-ai-today = { $count ->
    [one]1 AI अनुरोध आज
   *[other]{ $count } AI आज अनुरोध
}
device-cleanup = सफ़ाई की अनुमति दें
device-cleanup-until = { $time } तक पुराने बैकअप हटा सकते हैं
device-cleanup-stop = सफ़ाई बंद करो
device-cleanup-allowed = { $name } पुराने बैकअप को एक घंटे के लिए हटा सकता है
device-cleanup-failed = सफ़ाई की अनुमति नहीं थी
device-quota = बैकअप स्थान…
device-quota-title = { $name } के लिए बैकअप स्थान
device-quota-label = अधिकांश स्थान, GB में
device-quota-hint = पूल की खाली जगह के अलावा किसी भी सीमा तक खाली न छोड़ें।
device-quota-invalid = गीगाबाइट की पूर्ण संख्या दर्ज करें
device-quota-save = सहेजें
device-quota-failed = बैकअप स्थान नहीं बदला गया
device-remove = निकालना…
device-remove-title = { $name } हटाएं?
device-remove-body = यह अब { $server } तक नहीं पहुंच सकता। सर्वर का दोबारा उपयोग करने के लिए, इसे दोबारा जोड़ें।
device-remove-backups = इसका बैकअप सर्वर पर रहता है, और { $account } का दूसरा कंप्यूटर उनसे रीस्टोर कर सकता है।
device-remove-files = { $account } का शेयर पासवर्ड बदल जाता है, और { $account } के अन्य युग्मित कंप्यूटरों को नया पासवर्ड प्राप्त होता है।
device-remove-confirm = हटाएँ
device-removed = { $name } हटा दिया गया
device-remove-failed = कंप्यूटर हटाया नहीं गया
pairing-code-title = जोड़ना { $device }
pairing-code-body = { $account } { $device } को जोड़ रहा है। इस कोड को { $device } पर टाइप करें।
pairing-code-label = युग्मन कोड
pairing-code-expires = { $time } में समाप्त होता है
pairing-code-hint = यदि आपने इसे प्रारंभ नहीं किया है, तो कोड साझा न करें और युग्मन रद्द कर दें। कोड केवल एक प्रयास के लिए काम करता है।
pairing-code-hint-console = यदि आपने इसे प्रारंभ नहीं किया है, तो कोड साझा न करें. कोड केवल एक प्रयास के लिए काम करता है।
pairing-code-cancel = युग्मन रद्द करें
pairing-cancel-failed = जोड़ी रद्द नहीं की गई थी

## Settings: apps and AI
settings-apps-title = ऐप्स
settings-plain-ports = होम नेटवर्क पर सादे वेब पते
settings-plain-ports-hint = ऐप http://{ $server }.local और अपने पोर्ट पर भी उत्तर देते हैं। केवल उनके सुरक्षित पते उपयोग करने के लिए इसे बंद करें।
settings-plain-ports-open-title = ऐप्स के सादे वेब पते खोलें?
settings-plain-ports-close-title = ऐप्स के सादे वेब पते बंद करें?
settings-plain-ports-open = ऐप्स खोलें और पुनरारंभ करें
settings-plain-ports-close = ऐप्स बंद करें और पुनरारंभ करें
settings-plain-ports-opened = ऐप्स के सादे वेब पते खुले हैं
settings-plain-ports-closed = ऐप्स केवल अपने सुरक्षित पते पर ही उत्तर देते हैं
settings-ai-title = AI
settings-ai-ready = युग्मित कंप्यूटर और ऐप्स सर्वर के AI का उपयोग कर सकते हैं
settings-ai-running = चल रहा है
settings-ai-stopped = नहीं चल रहा है
settings-ai-models = मॉडल: { $models }
settings-ai-no-models = सर्वर के AI में कोई मॉडल नहीं है
settings-ai-no-models-hint = युग्मित कंप्यूटर और ऐप्स से इसका उपयोग करने के लिए सर्वर पर एक मॉडल जोड़ें।
settings-ai-off = सर्वर का AI नहीं चल रहा है
settings-ai-off-hint = युग्मित कंप्यूटर अपने स्वयं के AI का उपयोग करते रहते हैं। बड़े मॉडल साझा करने के लिए सर्वर पर AI सेवा स्थापित करें।
boot-title = बूट और डिस्क सुरक्षा
boot-description = यह सर्वर कैसे प्रारंभ होता है और अपने सिस्टम डिस्क की सुरक्षा कैसे करता है।
boot-on = चालू
boot-off = बंद
boot-unavailable = अनुपलब्ध
boot-secure = सुरक्षित बूट
boot-secure-on = फ़र्मवेयर केवल हस्ताक्षरित बूट सॉफ़्टवेयर प्रारंभ करता है, और सिस्टम में इस सर्वर की अपनी कुंजी होनी चाहिए।
boot-secure-off = फ़र्मवेयर में बंद कर दिया गया है, इसलिए सर्वर वह सॉफ़्टवेयर भी प्रारंभ कर देगा जिसके लिए हस्ताक्षरित नहीं है।
boot-secure-unavailable = इस सर्वर के फर्मवेयर में कोई Secure Boot नहीं है, या यह लीगेसी (BIOS) मोड में शुरू हुआ है।
boot-lockdown = कर्नेल लॉकडाउन
boot-lockdown-on = अहस्ताक्षरित कर्नेल मॉड्यूल और चल रहे कर्नेल को बदलने के अन्य तरीकों को ब्लॉक करता है, यहां तक ​​कि प्रशासकों के लिए भी।
boot-lockdown-off = बंद: यह सर्वर लॉकडाउन से पहले स्थापित किया गया था, यह enzimOS सर्वर का हिस्सा था, या इसने एक अलग सिस्टम शुरू किया था।
boot-disk = सिस्टम डिस्क एन्क्रिप्शन
boot-encrypted = कूट रूप दिया गया
boot-not-encrypted = एन्क्रिप्ट नहीं किया गया
boot-disk-encrypted = सिस्टम और इस सर्वर की कुंजियाँ एन्क्रिप्टेड हैं। अन्य डिस्क पर स्टोरेज पूल इसके द्वारा एन्क्रिप्ट नहीं किए जाते हैं।
boot-disk-plain = सर्वर की सिस्टम डिस्क को एन्क्रिप्ट करने के लिए उसे पुनः स्थापित करें। अन्य डिस्क पर स्टोरेज पूल रखे जाते हैं।
boot-unlock = प्रारंभ में अनलॉक करना
boot-unlock-automatic = स्वचालित
boot-unlock-setting-up = की स्थापना
boot-unlock-recovery = पुनर्प्राप्ति कुंजी
boot-unlock-sealed = TPM डिस्क को तब अनलॉक करता है जब सर्वर अपना स्वयं का हस्ताक्षरित सिस्टम शुरू करता है, जिसमें अपडेट के बाद भी शामिल है। यदि बूट सेटअप बदलता है, तो सर्वर उसकी पुनर्प्राप्ति कुंजी मांगता है।
boot-unlock-first-start = स्वचालित रूप से अनलॉक हो जाता है. अगली शुरुआत में सेटअप समाप्त हो जाता है.
boot-unlock-custom = TPM डैशबोर्ड के बाहर बने सेटअप के साथ डिस्क को अनलॉक करता है।
boot-unlock-none = प्रत्येक प्रारंभ में सर्वर की स्क्रीन पर पुनर्प्राप्ति कुंजी टाइप करें, या नीचे स्वचालित अनलॉकिंग सेट करें।
boot-unlock-no-tpm = इस सर्वर में कोई TPM नहीं है: प्रत्येक प्रारंभ में सर्वर की स्क्रीन पर पुनर्प्राप्ति कुंजी टाइप करें।
boot-rebind = स्वचालित अनलॉकिंग फिर से सेट करें
boot-rebind-hint = सर्वर द्वारा प्रारंभ में पुनर्प्राप्ति कुंजी मांगे जाने के बाद, उदाहरण के लिए Secure Boot या फ़र्मवेयर अपडेट चालू करने के बाद।
boot-rebind-button = स्थापित करना…
boot-rebind-title = स्वचालित रूप से फिर से अनलॉक करें?
boot-rebind-body = जब भी सर्वर उसी तरह शुरू होगा जैसे इस बार शुरू हुआ तो TPM डिस्क को अनलॉक कर देगा। वह पुनर्प्राप्ति कुंजी दर्ज करें जिसे आपने इंस्टॉल करते समय लिखा था। यह संग्रहित नहीं है.
boot-recovery-key = पुनर्प्राप्ति कुंजी
boot-rebind-confirm = स्थापित करना
boot-rebind-done = डिस्क फिर से स्वचालित रूप से अनलॉक हो जाती है
boot-enable-title = Secure Boot चालू करें
boot-enable-note = Secure Boot को चालू करने से सर्वर शुरू होने का तरीका बदल जाता है, इसलिए उस शुरुआत में यह अपनी पुनर्प्राप्ति कुंजी मांगता है। चाबी तैयार रखें, फिर यहां स्वचालित अनलॉकिंग फिर से सेट करें।
boot-enable-firmware = एक स्क्रीन और कीबोर्ड कनेक्ट करें, सर्वर को पुनरारंभ करें और इसकी फर्मवेयर सेटिंग्स में Secure Boot चालू करें। यदि यह प्रारंभ नहीं होता है, तो वहां तृतीय-पक्ष (Microsoft UEFI CA) प्रमाणपत्रों की भी अनुमति दें।
boot-enable-mok = अगली शुरुआत में, नीला MOK प्रबंधक दिखाई देने पर एक कुंजी दबाएँ। "डिस्क से कुंजी नामांकित करें" चुनें, बूट विभाजन चुनें, फिर ENROLL_THIS_KEY.cer।
boot-enable-fingerprint = जांचें कि फ़िंगरप्रिंट है:
boot-enable-reboot = पुष्टि करें, फिर रीबूट चुनें।

## System updates
updates-title = अपडेट
updates-unavailable = अपडेट उपलब्ध नहीं हैं
updates-description = यह सर्वर कौन सी रिलीज़ चलाता है, और कब अपडेट होता है।
updates-release = रिलीज़ { $sequence } · { $released }
updates-release-unknown = रिलीज़ ज्ञात नहीं है
updates-checking = अपडेट के लिए जांच कर रहा है…
updates-never-checked = अभी तक जाँच नहीं हुई.
updates-check-error = अंतिम जाँच विफल: { $error }
updates-available = रिलीज { $sequence } उपलब्ध है।
updates-up-to-date = अप टू डेट। { $when } की जाँच की गई।
updates-check = अब जांचें
updates-checking-short = जाँच हो रही है...
updates-check-failed = अद्यतनों की जाँच नहीं की जा सकी
updates-install = अद्यतन…
updates-install-title = रिलीज स्थापित करें { $sequence }
updates-install-confirm = अद्यतन और पुनः आरंभ करें
updates-installed = अद्यतन स्थापित है. सर्वर पुनरारंभ होता है.
updates-restore-point = पुनर्स्थापना बिंदु
updates-restore-point-hint = सिस्टम जैसा कि रिलीज़ { $sequence } के साथ था, { $when } को सहेजा गया। आपका डेटा इसका हिस्सा नहीं है.
updates-restore-point-hint-unknown = सिस्टम जैसा कि अंतिम अद्यतन से पहले था, { $when } सहेजा गया। आपका डेटा इसका हिस्सा नहीं है.
updates-no-restore-point = अभी तक कोई पुनर्स्थापना बिंदु नहीं है
updates-no-restore-point-hint = प्रत्येक अद्यतन सिस्टम को वैसे ही सहेजता है जैसे वह था, ताकि आप वापस जा सकें। केवल आखिरी वाला ही रखा गया है.
updates-roll-back = वापस रोल करें...
updates-roll-back-title = पुनर्स्थापना बिंदु पर लौटें
updates-roll-back-confirm = वापस रोल करें और पुनरारंभ करें
updates-rolling-back = सर्वर पुनरारंभ होता है और पुनर्स्थापना बिंदु पर वापस आ जाता है।
updates-automatic = स्वचालित अद्यतन
updates-automatic-hint-on = प्रत्येक दिन इस समय नई रिलीज़ इंस्टॉल करता है, फिर पुनरारंभ करता है। ऐप्स कुछ मिनटों के लिए रुक जाते हैं.
updates-automatic-hint-off = बंद। अपडेट तभी इंस्टॉल होते हैं जब आप चुनते हैं।
updates-automatic-time = अपना समय
updates-schedule-failed = स्वचालित अपडेट नहीं बदला जा सका
updates-custom = कस्टम
updates-custom-source = अपडेट दूसरे स्रोत से आते हैं
updates-custom-source-hint = { $url }, कुंजी { $key } द्वारा हस्ताक्षरित।
updates-default-source = डिफ़ॉल्ट स्रोत का उपयोग करें
updates-default-source-title = enzim.dev से दोबारा अपडेट लें
updates-default-source-done = अपडेट enzim.dev से फिर से आते हैं।
updates-unsupported = यह सर्वर स्वयं अद्यतन नहीं हो सकता
updates-unsupported-hint = इसे अपडेट मौजूद होने से पहले इंस्टॉल किया गया था। अपडेट पाने के लिए इसे दोबारा इंस्टॉल करें. अन्य डिस्क पर पूल रखे जाते हैं और उन्हें फिर से आयात किया जा सकता है। सेटिंग्स, खाते और युग्मित कंप्यूटर फिर से सेट किए गए हैं।
updates-reinstall-needed = पुनः स्थापित करने की आवश्यकता है
plan-update-released = जारी किया
plan-update-restore-point = सिस्टम जैसा अभी है उसे पुनर्स्थापना बिंदु के रूप में रखा गया है। यदि अद्यतन सिस्टम प्रारंभ नहीं होता है, तो सर्वर स्वयं उस पर वापस लौट आता है।
plan-update-restore-point-replaced = सिस्टम जैसा कि अब है, वर्तमान पुनर्स्थापना बिंदु को बदल देता है। यदि अद्यतन सिस्टम प्रारंभ नहीं होता है, तो सर्वर स्वयं उस पर वापस लौट आता है।
plan-update-restart = अद्यतन स्थापित होने पर सर्वर पुनः आरंभ होता है।
plan-update-restart-apps = अद्यतन स्थापित होने पर सर्वर पुनः आरंभ होता है। { $apps } रुकें और उसके बाद फिर से शुरू करें।
plan-update-packages = { $count ->
    [one]1 पैकेज परिवर्तन
   *[other]{ $count } पैकेज बदलते हैं
}
plan-update-new = नया, { $version }
plan-rollback-target = को लौटता है
plan-rollback-to-unknown = सिस्टम वैसा ही है जैसा आखिरी अपडेट से पहले था
plan-rollback-keeps = पूल, शेयर, स्नैपशॉट और ऐप्स का डेटा नहीं बदला जाता है।
plan-rollback-undoes = अद्यतन के बाद से सेटिंग्स, खातों और युग्मित कंप्यूटरों में किए गए परिवर्तन पूर्ववत हैं।
plan-rollback-restart = सर्वर समाप्त करने के लिए पुनरारंभ होता है।
plan-rollback-restart-apps = सर्वर समाप्त करने के लिए पुनरारंभ होता है। { $apps } रुकें और उसके बाद फिर से शुरू करें।
step-update-verify = जाँच की जा रही है कि अपडेट असली है...
step-update-download = अपडेट डाउनलोड हो रहा है...
step-apps-stop = ऐप्स रोके जा रहे हैं...
step-restore-point = पुनर्स्थापना बिंदु सहेजा जा रहा है...
step-update-install = अद्यतन स्थापित किया जा रहा है…
step-boot-update = नई प्रणाली शुरू करने की तैयारी...
step-restart = पुनः प्रारंभ हो रहा है...

## Linked servers
nav-servers = सर्वर
nav-network = नेटवर्क
servers-title = सर्वर
servers-description = यह सर्वर और इससे जुड़े enzimOS सर्वर। लिंक करने के लिए दोनों सर्वरों के व्यवस्थापक की आवश्यकता होती है।
servers-link = एक सर्वर लिंक करें
servers-unavailable = सर्वर अनुपलब्ध हैं
servers-this = यह सर्वर
servers-linked-by = { $host } · { $account } { $when } द्वारा लिंक किया गया
servers-none = कोई अन्य सर्वर लिंक नहीं है
servers-none-hint = यहां और उस सर्वर के सर्वर पेज दोनों को देखने के लिए किसी अन्य enzimOS सर्वर को लिंक करें।
servers-open = खोलें
servers-unlink = अनलिंक करें...
servers-unlink-title = { $name } को अनलिंक करें?
servers-unlink-body = { $name } और { $server } एक दूसरे को दिखाना बंद कर देते हैं। किसी भी सर्वर पर कुछ भी नहीं हटाया गया है, और आप उन्हें फिर से लिंक कर सकते हैं।
servers-unlink-confirm = अनलिंक
servers-unlinked = { $name } अनलिंक किया गया
servers-unlink-failed = सर्वर को अनलिंक नहीं किया जा सका
servers-linked = { $name } जुड़ा हुआ
servers-state-good = अच्छा
servers-state-attention = ध्यान देने की जरूरत है
servers-state-unreachable = जवाब नहीं दे रहा
servers-state-unlinked = वहां अनलिंक किया गया
servers-unreachable-hint = इसका कोई जवाब नहीं आया. यह बंद या किसी अन्य नेटवर्क पर हो सकता है.
servers-unreachable-since = अंतिम उत्तर { $when }। यह बंद या किसी अन्य नेटवर्क पर हो सकता है.
servers-unlinked-hint = यह अब इस सर्वर को स्वीकार नहीं करता है. इसे यहां अनलिंक करें, यदि आप चाहें तो इसे दोबारा लिंक करें।
servers-apps = ऐप्स
servers-apps-running = { $installed } का { $running } चल रहा है
servers-computers = कंप्यूटर
servers-computers-count = { $count ->
    [one]1 जोड़ा
   *[other]{ $count } युग्मित
}
servers-processor = प्रोसेसर
servers-memory = याद
servers-of = { $used } का { $total }
servers-pool-used = { $name } में प्रयुक्त स्थान
servers-no-pools = अभी तक कोई पूल नहीं.
servers-version-uptime = संस्करण { $version } · { $uptime } के लिए चल रहा है
servers-link-title = एक सर्वर लिंक करें
servers-link-body = दूसरे सर्वर के व्यवस्थापक खाते से साइन इन करें। फिर वह सर्वर अपने डैशबोर्ड और स्क्रीन पर छह अंकों का कोड दिखाता है, जिसे आप यहां टाइप करते हैं।
servers-link-looking = इस नेटवर्क पर सर्वर खोज रहे हैं...
servers-link-nearby = इस नेटवर्क पर सर्वर
servers-link-address = सर्वर
servers-link-address-hint = इसका नाम, जैसे nas.local, या इसका पता।
servers-link-account = उस सर्वर पर व्यवस्थापक
servers-link-account-hint = दूसरे सर्वर पर एक खाता, इस पर नहीं।
servers-link-totp = उस खाते को इसके दूसरे कारक की आवश्यकता है.
servers-link-totp-label = प्रमाणक ऐप से कोड
servers-link-continue = जारी रखें
servers-link-code-title = { $server } से कोड दर्ज करें
servers-link-code-body = { $server } अब अपने डैशबोर्ड और अपनी स्क्रीन पर छह अंकों का कोड दिखाता है। इसे यहां टाइप करें.
servers-link-code = कोड
servers-link-confirm = जोड़ना
servers-link-unreachable = दूसरे सर्वर ने उत्तर नहीं दिया. इसका नाम जांचें और यह भी जांचें कि यह इस नेटवर्क पर है या नहीं।
pairing-link-title = { $device } लिंक करना चाहता है
pairing-link-body = { $account } सर्वर { $device } को इससे लिंक कर रहा है। इस कोड को { $device } पर टाइप करें।
pairing-link-hint = यदि आपने इसे प्रारंभ नहीं किया है, तो कोड साझा न करें और लिंक रद्द कर दें। कोड केवल एक प्रयास के लिए काम करता है।
pairing-link-hint-console = यदि आपने इसे प्रारंभ नहीं किया है, तो कोड साझा न करें. कोड केवल एक प्रयास के लिए काम करता है।
pairing-link-cancel = लिंक न करें

## Changing a pool's layout

vdev-mirror = { $count } डिस्क का दर्पण
vdev-raidz1 = { $count } डिस्क का RAIDZ1
vdev-raidz2 = { $count } डिस्क का RAIDZ2
vdev-raidz3 = { $count } डिस्क का RAIDZ3
vdev-disk = एक डिस्क
vdev-role-data = डेटा · { $kind }
vdev-role-special = विशेष (मेटाडेटा और छोटी फ़ाइलें) · { $kind }
vdev-role-cache = कैश पढ़ें · { $kind }
vdev-role-log = लॉग लिखें · { $kind }
vdev-role-spare = अतिरिक्त · { $kind }
vdev-role-dedup = डेडअप तालिका · { $kind }
pool-activity = पृष्ठभूमि में काम करना
pool-cache-remove = हटाएँ
pool-change = पूल बदलें...
pool-change-title = { $name } बदलें
pool-change-advanced = उन्नत
pool-datasets = डेटासेट
pool-change-special-disks = 2 या 3 एसएसडी चुनें
pool-change-cache-disks = एक SSD चुनें
pool-change-no-ssds = कोई खाली एसएसडी नहीं. मेटाडेटा के लिए रीड कैश और तेज़ एसएसडी केवल एसएसडी पर मदद करते हैं, इसलिए हार्ड डिस्क की पेशकश नहीं की जाती है।
pool-change-disks = { $count ->
    [one]एक डिस्क चुनें
   *[other]{ $count } डिस्क या अधिक चुनें
}
pool-change-no-disks = कोई खाली डिस्क नहीं. सर्वर में एक डिस्क जोड़ें, या डिस्क के अंतर्गत पुराने डेटा से एक को मिटा दें।
pool-change-cache = एक SSD रीड कैश जोड़ें
pool-change-cache-why = अक्सर पढ़ी जाने वाली फ़ाइलों की प्रतियां तेज़ डिस्क पर रखता है। सुरक्षित: यदि डिस्क विफल हो जाती है, तो कुछ भी नहीं खोता है, इसलिए एक डिस्क पर्याप्त है।
pool-change-cache-title = { $name } में एक रीड कैश जोड़ें
pool-change-cache-hint = एक तेज़ डिस्क चुनें, जैसे NVMe SSD। यह आपके द्वारा अक्सर खोली जाने वाली फ़ाइलों को पढ़ने की गति बढ़ा देता है; लिखना तेज़ नहीं है.
pool-change-cache-confirm = मिटाएँ और कैश के रूप में जोड़ें
pool-change-cache-done = पढ़ें कैश को { $name } में जोड़ा गया
pool-change-space = अधिक स्थान के लिए डिस्क जोड़ें
pool-change-space-why = बाकी पूल के समान सुरक्षा के साथ डिस्क का एक समूह जोड़ता है।
pool-change-space-title = { $name } में डिस्क जोड़ें
pool-change-space-hint = { $count ->
    [one]एक डिस्क जोड़ें. पूल अपनी सभी डिस्क पर नई फ़ाइलें फैलाता है।
   *[other]{ $count } डिस्क या अधिक जोड़ें, पूल की अन्य डिस्क की तरह ही रखें। समान आकार की डिस्क कोई स्थान बर्बाद नहीं करतीं।
}
pool-change-space-single-warning = इस पूल की कोई प्रतियाँ नहीं हैं. एक डिस्क जोड़ने से स्थान जुड़ जाता है, लेकिन किसी भी डिस्क को खोने पर पूरा पूल खो जाता है। प्रतिलिपि रखने के लिए इसके बजाय एक मिरर डिस्क जोड़ें।
pool-change-space-confirm = मिटाएँ और जोड़ें
pool-change-space-done = डिस्क को { $name } में जोड़ा गया
pool-change-attach-raidz = RAIDZ में एक डिस्क जोड़ें
pool-change-attach-raidz-why = RAIDZ विस्तार: ऑनलाइन रहने पर पूल लगभग एक डिस्क के स्थान से बढ़ता है। पहले लिखी गई फ़ाइलें दोबारा लिखे जाने तक अपना पुराना समता लेआउट बनाए रखती हैं।
pool-change-attach-mirror = एक दर्पण डिस्क जोड़ें
pool-change-attach-mirror-why = हर चीज़ की पूरी कॉपी दूसरी डिस्क पर रखता है, ताकि पूल एक को खोने से बच जाए।
pool-change-attach-title = { $name } में एक डिस्क जोड़ें
pool-change-attach-hint = कम से कम पूल की डिस्क जितनी बड़ी डिस्क चुनें। प्रतिलिपि पृष्ठभूमि में चलती है; पूल उपयोग योग्य रहता है।
pool-change-attach-confirm = मिटाएँ और जोड़ें
pool-change-attach-done = { $name } नई डिस्क ले रहा है
pool-change-upgrade = किसी बड़ी डिस्क से बदलें
pool-change-upgrade-why = स्वैप डिस्क एक समय में एक होती है जबकि पूल अपनी सुरक्षा बनाए रखता है। एक बार जब समूह में प्रत्येक डिस्क बड़ी हो जाती है, तो पूल अपने आप बढ़ जाता है।
pool-change-upgrade-title = { $name } की डिस्क को बड़ी डिस्क से बदलें
pool-change-upgrade-hint = पुरानी डिस्क तब तक उपयोग में रहती है जब तक कि नई डिस्क पूरी प्रतिलिपि नहीं रखती है, फिर यह अपने पुराने डेटा के साथ पूल को तब तक छोड़ देती है जब तक आप इसे मिटा नहीं देते। दूसरों को भी इसी तरह बदलें।
pool-change-upgrade-old = बाहर निकालने के लिए डिस्क
pool-change-upgrade-new = लगाने के लिए बड़ी डिस्क
pool-change-upgrade-confirm = नई डिस्क मिटाएँ और बदलें
pool-change-upgrade-done = { $name } अब बड़ी डिस्क का उपयोग करता है
pool-change-special = फ़ोल्डर लिस्टिंग और छोटी फ़ाइलों के लिए तेज़ SSD जोड़ें
pool-change-special-why = पूल के मेटाडेटा और फ़ाइलों को तेज़ SSDs पर 64 KB तक रखता है। केवल प्रतिबिंबित: यदि यह खो जाता है, तो पूरा पूल खो जाता है।
pool-change-special-title = { $name } में तेज़ SSD जोड़ें
pool-change-special-hint = दो या तीन एसएसडी चुनें; वे दर्पण बन जाते हैं। फ़ोल्डर सूची और छोटी फ़ाइलें तेज़ हो जाती हैं।
pool-change-special-warning = विशेष वीदेव हमेशा के लिए पूल का हिस्सा बन जाता है। यदि इसकी सभी डिस्क विफल हो जाती हैं, तो { $name } की प्रत्येक फ़ाइल खो जाती है, यहां तक ​​कि अन्य डिस्क पर भी। अच्छे SSDs का उपयोग करें, कभी भी USB डिस्क का उपयोग न करें।
pool-change-special-confirm = SSDs मिटाएँ और जोड़ें
pool-change-special-done = तेज़ SSDs को { $name } में जोड़ा गया
pool-change-remove-cache-title = { $name } से रीड कैश हटाएं?
pool-change-remove-cache-hint = कुछ भी नहीं खोया है: कैश में केवल प्रतियां हैं। डिस्क अपना पुराना डेटा तब तक रखती है जब तक आप उसे मिटा नहीं देते।
pool-change-remove-cache-confirm = हटाएँ
pool-change-remove-cache-done = पढ़ें कैश को { $name } से हटा दिया गया
pool-change-delete = इस पूल को हटाएँ
pool-change-delete-why = पूल और उसके शेयरों को हटा देता है और उसकी डिस्क को मुक्त कर देता है। जब तक आप उन्हें मिटा नहीं देते तब तक डिस्क में पठनीय डेटा बना रह सकता है।
pool-change-delete-title = { $name } हटाएं?
pool-change-delete-hint = समीक्षा सूचीबद्ध करती है कि { $name } पर क्या निर्भर करता है। सबसे पहले इसके शेयर्स और इसे इस्तेमाल करने वाले ऐप्स को हटा दिया जाता है।
pool-change-delete-warning = { $name } में प्रत्येक फ़ाइल, स्नैपशॉट और बैकअप हमेशा के लिए हटा दिया जाता है। आपको जो कुछ भी चाहिए उसे पहले कॉपी करें।
pool-change-delete-type = पुष्टि करने के लिए { $name } टाइप करें
pool-change-delete-confirm = पूल हटाएँ
pool-change-delete-done = { $name } हटा दिया गया; जब तक आप उन्हें मिटा नहीं देते तब तक इसकी डिस्क में पढ़ने योग्य डेटा बना रह सकता है
step-pool-add = डिस्क जोड़ रहा है...
step-pool-expand = विस्तार शुरू हो रहा है...
step-pool-mirror = डिस्क संलग्न किया जा रहा है...
step-pool-remove-device = डिस्क हटाई जा रही है...
step-pool-stop-apps = इसके ऐप्स को रोकना और हटाना...
step-pool-remove-shares = अपने शेयर हटा रहा है...
step-pool-destroy = पूल हटाया जा रहा है...
step-disk-erase = डिस्क मिटाई जा रही है...
plan-step-checking-disks = जांचें कि डिस्क वही हैं जिन्हें आपने चुना है
plan-step-pool-add = डिस्क को पूल में जोड़ें
plan-step-pool-expand = RAIDZ को एक डिस्क से चौड़ा करें; यह पृष्ठभूमि में समाप्त होता है
plan-step-pool-mirror = डिस्क संलग्न करें; प्रतिलिपि पृष्ठभूमि में समाप्त हो जाती है
plan-step-pool-remove-device = कैश डिस्क को पूल से बाहर निकालें
plan-step-pool-stop-apps = जो ऐप्स इसका उपयोग करते हैं उन्हें रोकें और हटाएं
plan-step-pool-remove-shares = इसके शेयर हटा दें
plan-step-pool-destroy = पूल हटाएँ
plan-step-disk-erase = संपूर्ण डिस्क मिटाएँ
plan-added = जोड़ता
plan-cache-safe = कैश में केवल प्रतियां होती हैं: इसे खोने पर कभी भी डेटा नहीं खोता है।
plan-special-risk = इस विशेष वीडीवी को खोने से पूरा पूल खो जाता है। यह एक दर्पण है, इसलिए इसकी एक डिस्क सुरक्षित रूप से विफल हो सकती है।
plan-no-redundancy = पूल कोई प्रतिलिपि नहीं रखता: इसकी किसी भी डिस्क को खोने पर सब कुछ खो जाता है।
plan-expands = विस्तार से पहले लिखी गई फ़ाइलें दोबारा लिखे जाने तक अपना पुराना समता लेआउट बनाए रखती हैं।
plan-destroys = पूल में सब कुछ हटा दिया गया है.
plan-removes-shares = शेयर हटाए गए: { $shares }
plan-removes-apps = ऐप्स हटा दिए गए (इस पूल में उनका डेटा हटा दिया गया है): { $apps }
plan-removes-backups = यहां रखे गए डिवाइस बैकअप हटा दिए गए हैं: { $dataset }
plan-removes-datasets = डेटासेट हटाए गए: { $datasets }
plan-removes-snapshots = { $count ->
    [one]एक स्नैपशॉट हटा दिया गया
   *[other]{ $count } स्नैपशॉट हटा दिए गए
}
plan-upgrade = पुरानी डिस्क पूल में तब तक रहती है जब तक कि नई डिस्क पूरी कॉपी न रख ले।
plan-removed-disks = पूल छोड़ देता है

## Files

files-title = फ़ाइलें
files-description = शेयरों में फ़ाइलें आप खोल सकते हैं, क्योंकि आपके कंप्यूटर उन्हें नेटवर्क पर देखते हैं।
files-share = साझा
files-location = स्थान
files-upload = अपलोड करें
files-new-folder = नया फ़ोल्डर
files-no-shares = अभी खुलने के लिए कोई शेयर नहीं है
files-no-shares-hint = एक व्यवस्थापक आपको शेयर पृष्ठ पर पहुंच प्रदान करता है।
files-read-only = आप { $share } से देख और डाउनलोड कर सकते हैं, लेकिन इसे बदल नहीं सकते।
files-empty = यह फ़ोल्डर खाली है।
files-empty-writable = यह फ़ोल्डर खाली है। फ़ाइलें यहां छोड़ें या अपलोड का उपयोग करें।
files-drop-hint = फ़ाइलों को इस फ़ोल्डर में अपलोड करने के लिए उन्हें यहां छोड़ें।
files-name = नाम
files-size = आकार
files-modified = संशोधित
files-select-all = सब कुछ चुनें
files-select = { $name } चुनें
files-selected = { $count ->
    [one]1 चयनित
   *[other]{ $count } चयनित
}
files-download = डाउनलोड करें
files-rename = नाम बदलें
files-move = कदम
files-delete = हटाएँ
files-restore = पुनर्स्थापित करें
files-snapshots = पहले के संस्करण
files-other-snapshot = किसी और वक़्त
files-snapshots-title = { $share } के पुराने संस्करण
files-snapshots-hint = स्नैपशॉट शेयर को वैसे ही रखते हैं जैसे वह था। चारों ओर देखने और उसमें से फ़ाइलें पुनर्स्थापित करने के लिए एक खोलें।
files-snapshots-none = अभी तक कोई स्नैपशॉट नहीं. स्नैपशॉट पृष्ठ पर इस शेयर के डेटासेट के लिए उन्हें चालू करें।
files-in-snapshot = आप इस शेयर को वैसे ही देख रहे हैं जैसे यह { $when } पर था। यह केवल पढ़ने योग्य है; फ़ाइलें चुनें और उन्हें पुनर्स्थापित करें.
files-back-to-now = अभी वापस जाएँ
files-snapshot-manual = हाथ से लिया गया: { $name }
files-uploads = अपलोड हो रहा है
files-move-to = करने के लिए कदम
files-move-no-folders = यहां कोई फ़ोल्डर नहीं है.
files-mkdir-title = नया फ़ोल्डर
files-mkdir-confirm = बनाएँ
files-mkdir-done = फ़ोल्डर बनाया गया
files-rename-title = “{ $name }” का नाम बदलें
files-rename-confirm = नाम बदलें
files-rename-done = नाम बदलकर
files-move-title = { $count ->
    [one]“{ $name }” ले जाएँ
   *[other]{ $count } आइटम ले जाएँ
}
files-move-confirm = यहाँ चले जाओ
files-move-done = { $count ->
    [one]ले जाया गया
   *[other]{ $count } आइटम ले जाया गया
}
files-delete-title = { $count ->
    [one]"{ $name }" हटाएं?
   *[other]{ $count } आइटम हटाएं?
}
files-delete-body = हटाई गई फ़ाइलें हमेशा के लिए चली गईं।
files-delete-body-snapshots = आप उन्हें पुराने संस्करण से वापस पा सकते हैं जबकि उसका स्नैपशॉट रखा हुआ है।
files-delete-confirm = हटाएँ
files-delete-done = { $count ->
    [one]हटाए गए
   *[other]{ $count } आइटम हटा दिए गए
}
files-restore-title = { $count ->
    [one]"{ $name }" पुनर्स्थापित करें?
   *[other]{ $count } आइटम पुनर्स्थापित करें?
}
files-restore-body = उन्हें वापस वैसे ही कॉपी किया जाता है जैसे वे { $when } पर थे। अब उसी नाम वाली फ़ाइलें रखी जाती हैं; पुनर्स्थापित प्रतियों को एक नंबर मिलता है।
files-restore-confirm = पुनर्स्थापित करें
files-restored = { $count ->
    [one]पुनः स्थापित किए गए
   *[other]{ $count } आइटम पुनर्स्थापित किए गए
}

## Maintenance

settings-maintenance = रखरखाव
settings-logs = लॉग्स
settings-logs-hint = सर्वर ने क्या लिखा, नवीनतम अंतिम। तब उपयोगी जब कोई चीज़ काम नहीं करती।
settings-logs-source = जो लॉग करता है
settings-logs-show = दिखाएँ
settings-logs-refresh = रीफ़्रेश करें
settings-logs-empty = कुछ भी लॉग नहीं किया गया.
settings-logs-problems = चेतावनियाँ और त्रुटियाँ
settings-logs-server = enzimOS सर्वर
settings-logs-storage = पूल और डिस्क
settings-logs-shares = शेयरों
settings-logs-network = नेटवर्क और VPN
settings-logs-apps = ऐप्स
settings-logs-vms = आभाषी दुनिया
settings-logs-updates = अपडेट
settings-restart = पुनः आरंभ करें
settings-restart-hint = ऐप्स और शेयर साफ़ तौर पर बंद हो जाते हैं और अपने आप फिर से शुरू हो जाते हैं।
settings-restart-button = पुनः आरंभ करें
settings-restart-title = { $server } को पुनः प्रारंभ करें?
settings-restart-done = पुनः आरंभ करना; डैशबोर्ड एक या दो मिनट में वापस आ जाता है
settings-shutdown = बंद करें
settings-shutdown-hint = सर्वर बंद कर देता है. इसके पावर बटन से इसे फिर से शुरू करें।
settings-shutdown-button = बंद करें
settings-shutdown-title = { $server } बंद करें?
settings-shutdown-done = बंद करना
step-power-restart = पुनः प्रारंभ हो रहा है...
step-power-shutdown = बंद करना…
plan-step-power-restart = कुछ सेकंड में पुनः प्रारंभ करें
plan-step-power-shutdown = कुछ ही सेकंड में बंद हो जाओ
plan-power-restart = जब तक सर्वर वापस नहीं आता, आमतौर पर एक या दो मिनट में शेयर और ऐप्स अनुपलब्ध होते हैं।
plan-power-shutdown = शेयर, ऐप्स और बैकअप तब तक रुक जाते हैं जब तक कोई अपने पावर बटन से सर्वर को दोबारा चालू नहीं कर देता।
plan-power-apps-restart = ये ऐप्स बंद हो जाते हैं और फिर से शुरू हो जाते हैं: { $apps }
plan-power-apps-shutdown = ये ऐप्स बंद हो जाते हैं: { $apps }

## Notification agents

alerts-title = सूचनाएँ
alerts-description = जहां सर्वर आपको इस डैशबोर्ड और आपके युग्मित कंप्यूटरों के अलावा विफल डिस्क, पूल, अपडेट और ऐप्स के बारे में बताता है।
alerts-add = एक अधिसूचना सेवा जोड़ें
alerts-unavailable = अधिसूचना सेवाएँ लोड नहीं की जा सकतीं
alerts-none = यह केवल डैशबोर्ड और युग्मित कंप्यूटर के बारे में बताया गया है
alerts-none-hint = ईमेल, एनटीएफवाई या पुशओवर जैसा फ़ोन ऐप या चैट जोड़ें ताकि आप घर से दूर समस्याओं के बारे में सुन सकें।
alerts-test = परीक्षा
alerts-test-sent = परीक्षण { $name } के माध्यम से भेजा गया
alerts-test-failed = { $name } परीक्षण नहीं भेज सका
alerts-saved = { $name } सहेजा गया
alerts-removed = { $name } हटा दिया गया
alerts-remove = हटाएँ
alerts-save = सहेजें
alerts-save-test = सहेजें और परीक्षण भेजें
alerts-failing = असफलता
alerts-off = बंद
alerts-last-failed = अंतिम प्रेषण विफल: { $error }
alerts-kind = सेवा
alerts-name = नाम
alerts-optional = (वैकल्पिक)
alerts-secret-kept = सहेजा गया; इसे रखने के लिए खाली छोड़ दें
alerts-min-level = स्तर
alerts-level-info = सब कुछ
alerts-level-success = सब कुछ
alerts-level-warning = चेतावनियाँ और त्रुटियाँ
alerts-level-error = केवल त्रुटियाँ
alerts-events = मुझे भेजें
alerts-enabled = सूचनाएं भेजें
alerts-summary = दैनिक सारांश
alerts-summary-hint = पूल, डिस्क, ऐप्स और दिन की चेतावनियाँ, दिन में एक बार, उन सेवाओं के लिए, जिन पर दैनिक सारांश टिक किया गया है।
alerts-summary-never = कभी नहीं
alerts-summary-saved = { $hour } पर दैनिक सारांश
alerts-summary-off-saved = कोई दैनिक सारांश नहीं
alerts-kind-smtp = ईमेल
alerts-kind-ntfy = ntfy
alerts-kind-gotify = गोटिफाइ
alerts-kind-pushover = छोटी बात
alerts-kind-discord = कलह
alerts-kind-telegram = टेलीग्राम
alerts-kind-slack = ढीला
alerts-kind-webhook = WEbhook
alerts-kind-smtp-hint = आपके मेल प्रदाता के एसएमटीपी सर्वर के माध्यम से ईमेल भेजता है। अधिकांश को आपके सामान्य पासवर्ड के बजाय ऐप पासवर्ड की आवश्यकता होती है।
alerts-kind-ntfy-hint = आपके फ़ोन पर ntfy ऐप पर पुश करता है। ऐसा विषय नाम चुनें जिसका कोई अनुमान न लगा सके, या टोकन के साथ अपने स्वयं के ntfy सर्वर का उपयोग करें।
alerts-kind-gotify-hint = आपके अपने Gotify सर्वर पर पुश करता है। वहां एक एप्लिकेशन बनाएं और उसका टोकन पेस्ट करें।
alerts-kind-pushover-hint = पुशओवर ऐप पर पुश करता है। आपकी उपयोगकर्ता कुंजी Pushover.net पर है; वहां टोकन के लिए एक एप्लिकेशन बनाएं।
alerts-kind-discord-hint = डिस्कोर्ड चैनल पर पोस्ट। चैनल की सेटिंग में एक वेबहुक बनाएं और उसका पता पेस्ट करें।
alerts-kind-telegram-hint = टेलीग्राम बॉट से भेजा जाता है. @BotFather के साथ एक बनाएं, इसे एक संदेश भेजें, फिर इसका टोकन और अपनी चैट ID पेस्ट करें।
alerts-kind-slack-hint = आने वाले वेबहुक के माध्यम से स्लैक चैनल पर पोस्ट।
alerts-kind-webhook-hint = किसी भी पते पर JSON (सर्वर, ईवेंट, स्तर, शीर्षक, मुख्य भाग, समय) पोस्ट करता है। एक रहस्य के साथ, प्रत्येक अनुरोध में एक X-Enzimos-Signature HMAC-SHA256 हेडर होता है।
alerts-field-host = एसएमटीपी सर्वर
alerts-field-port = पत्तन
alerts-field-security = एन्क्रिप्शन
alerts-field-user = उपयोगकर्ता नाम
alerts-field-password = पासवर्ड
alerts-field-from = से
alerts-field-to = (कई को अल्पविराम से अलग किया गया)
alerts-field-server = सर्वर
alerts-field-topic = विषय
alerts-field-token = टोकन
alerts-field-chat = चैट ID
alerts-field-url = पता
alerts-field-secret = हस्ताक्षर करने का रहस्य
alerts-security-starttls = STARTTLS (पोर्ट 587)
alerts-security-tls = TLS (पोर्ट 465)
alerts-security-none = कोई नहीं (केवल स्थानीय रिले)
alerts-event-disks = डिस्क स्वास्थ्य
alerts-event-temperature = डिस्क तापमान
alerts-event-smart = स्मार्ट परीक्षण
alerts-event-burn-in = डिस्क बर्न-इन
alerts-event-pools = पूल स्वास्थ्य
alerts-event-checks = स्क्रब और समता जांच
alerts-event-power = यूपीएस और बिजली
alerts-event-network = नेटवर्क और VPN
alerts-event-apps = ऐप्स
alerts-event-automation = स्वचालन
alerts-event-replication = प्रतिकृति
alerts-event-vms = आभाषी दुनिया
alerts-event-updates = अपडेट
alerts-event-backups = बैकअप
alerts-event-devices = युग्मित कंप्यूटर
alerts-event-system = अन्य
alerts-event-summary = दैनिक सारांश

## Logs, diagnostics, disk checks and burn-in

settings-logs-since = से
settings-logs-since-hour = आखिरी घंटा
settings-logs-since-day = अंतिम दिन
settings-logs-since-boot = जब से सर्वर चालू हुआ
settings-logs-since-week = पिछले सप्ताह
settings-logs-since-all = सब कुछ रखा
settings-logs-search = खोजें
settings-logs-search-hint = खोजने के लिए शब्द
settings-logs-save = फ़ाइल के रूप में सहेजें
settings-diagnostics = निदान
settings-diagnostics-hint = आपकी सहायता करने वाले किसी व्यक्ति के साथ साझा करने के लिए एक फ़ाइल: लॉग, संग्रहण, डिस्क रिपोर्ट और संस्करण। नाम, खाते, क्रमांक और पते हटा दिए जाते हैं।
settings-diagnostics-download = डाउनलोड करें
disk-checks-title = डिस्क जाँच
disk-checks-description = जब डिस्क काम करती रहती हैं तो वे स्वयं का परीक्षण करती हैं, और जब वे बहुत अधिक गर्म हो जाती हैं तो सर्वर चेतावनी देता है।
disk-checks-unavailable = डिस्क जाँच लोड नहीं की जा सकती
disk-checks-short = त्वरित आत्म-परीक्षण
disk-checks-short-hint = प्रति डिस्क लगभग दो मिनट; डिस्क के इलेक्ट्रॉनिक्स और उसकी सतह के नमूने की जाँच करता है।
disk-checks-long = पूर्ण आत्म परीक्षण
disk-checks-long-hint = पूरी डिस्क पढ़ता है; बड़ी डिस्क पर घंटे. यह पृष्ठभूमि में चलता है और डिस्क को थोड़ा धीमा कर देता है।
disk-checks-temperatures = जब डिस्क (डिग्री सेल्सियस) पर पहुंच जाए तो चेतावनी दें
disk-checks-hdd-warning = हार्ड डिस्क: गर्म
disk-checks-hdd-critical = हार्ड डिस्क: बहुत गर्म
disk-checks-ssd-warning = SSD: गर्म
disk-checks-ssd-critical = SSD: बहुत गर्म
disk-checks-save = सहेजें
disk-checks-saved = डिस्क जाँच सहेजी गई
disk-checks-not-saved = डिस्क जाँचें सहेजी नहीं गईं
disk-smart-none = यह डिस्क कोई स्मार्ट डेटा रिपोर्ट नहीं करती
disk-smart-none-hint = USB बाड़े और वर्चुअल डिस्क अक्सर इसे छिपाते हैं। इसकी सेहत पर नजर नहीं रखी जा सकती.
disk-temperature = तापमान
disk-hours = पर संचालित
disk-hours-value = { $hours } घंटे
disk-years = { $years } वर्ष
disk-health = स्वास्थ्य
disk-test-short = एक त्वरित परीक्षण चलाएँ
disk-test-long = पूर्ण परीक्षण चलाएँ
disk-test-unsupported = यह डिस्क स्व-परीक्षण नहीं चला सकती.
disk-test-running = एक स्व-परीक्षण चल रहा है: { $remaining }% शेष
disk-test-started-short = त्वरित आत्म-परीक्षण प्रारंभ हुआ
disk-test-started-long = पूर्ण आत्मपरीक्षण प्रारम्भ हुआ
disk-test-minutes = डिस्क को उम्मीद है कि इसमें { $minutes } मिनट लगेंगे।
disk-tests = आत्म परीक्षण
disk-tests-none = अभी तक कोई स्व-परीक्षण रिकॉर्ड नहीं किया गया।
disk-test-kind = परीक्षा
disk-test-result = परिणाम
disk-test-at = कब
disk-test-hours = { $hours } घंटे पर
disk-attributes = { $count ->
    [one]1 स्मार्ट विशेषता
   *[other]{ $count } स्मार्ट विशेषताएँ
}
disk-attribute = गुण
disk-attribute-value = कीमत
disk-attribute-worst = बहुत बुरा
disk-attribute-threshold = सीमा
disk-attribute-raw = कच्चा
burn-in = जलाकर निशाल बनाना
burn-in-why = डेटा पर भरोसा करने से पहले इस डिस्क का परीक्षण करें
burn-in-why-hint = एक नई या सेकेंड-हैंड डिस्क जो विफल हो जाती है, वह अक्सर अपने पहले सप्ताह में विफल हो जाती है। एक बर्न-इन अब उसे ढूंढता है।
burn-in-start = जलाकर निशाल बनाना…
burn-in-again = फिर से जल जाओ...
burn-in-title = { $model } में जलाएं
burn-in-explain = सर्वर संपूर्ण डिस्क को लिखता और पढ़ता है, फिर डिस्क अपना पूर्ण स्व-परीक्षण चलाती है। जो काउंटर घिसाव दिखाते हैं उनकी तुलना पहले और बाद में की जाती है। आप इस बीच सर्वर का उपयोग कर सकते हैं; यह डिस्क समाप्त होने तक किसी पूल में शामिल नहीं हो सकती।
burn-in-mode = परीक्षा
burn-in-mode-write = लिखें और जांचें (डिस्क मिटा दें)
burn-in-mode-read = केवल पढ़ने के लिए (उस पर जो है उसे रखता है)
burn-in-mode-write-hint = संपूर्ण डिस्क पर चार पैटर्न: यहां लगभग { $hours } घंटे, साथ ही स्व-परीक्षण। नई डिस्क के लिए संपूर्ण परीक्षण।
burn-in-mode-read-hint = प्रत्येक ब्लॉक को एक बार पढ़ता है: लगभग { $hours } घंटे, साथ ही स्व-परीक्षण। अपठनीय क्षेत्र ढूँढ़ता है लेकिन कमज़ोर नहीं।
burn-in-confirm-write = मिटाओ और जलाओ
burn-in-confirm-read = प्रारंभ करें
burn-in-started-toast = बर्न-इन शुरू हुआ; जब यह समाप्त होगा तो आपको बताया जाएगा
burn-in-phase-badblocks = हर ब्लॉक का परीक्षण
burn-in-phase-smart = डिस्क के पूर्ण स्व-परीक्षण की प्रतीक्षा की जा रही है
burn-in-phase-done = समाप्त हो रहा है
burn-in-started = प्रारंभ { $when } · { $mode }
burn-in-stop = रोकें
burn-in-stop-title = बर्न-इन बंद करो?
burn-in-stopped-toast = बर्न-इन बंद हो गया
burn-in-result-passed = बर्न-इन पारित हो गया
burn-in-result-failed = बर्न-इन विफल रहा
burn-in-result-stopped = अंत से पहले बर्न-इन बंद हो गया
burn-in-badge-passed = बर्न-इन पास कर लिया
burn-in-badge-failed = विफल बर्न-इन
burn-in-badge-stopped = रोका गया
burn-in-badge-running = बर्न-इन { $percent }%
burn-in-counter = विरोध करना
burn-in-before = पहले
burn-in-after = बाद
burn-in-bad-blocks = ख़राब ब्लॉक मिले
burn-in-counter-reallocated = बदले गए सेक्टर
burn-in-counter-pending = अस्थिर क्षेत्र
burn-in-counter-uncorrectable = अपठनीय क्षेत्र
burn-in-counter-crcErrors = केबल त्रुटियाँ
burn-in-counter-mediaErrors = मीडिया त्रुटियाँ
burn-in-smart-test = पूर्ण आत्म परीक्षण
burn-in-smart-passed = उत्तीर्ण
burn-in-smart-failed = विफल
burn-in-smart-unavailable = अनुपलब्ध
step-smart-test = स्व-परीक्षण प्रारंभ करना...
step-burn-in-start = बर्न-इन प्रारंभ करना...
step-burn-in-stop = बर्न-इन को रोकना...
plan-step-smart-test = स्व-परीक्षण प्रारंभ करें
plan-step-burn-in-start = पृष्ठभूमि में बर्न-इन प्रारंभ करें
plan-step-burn-in-stop = बर्न-इन बंद करो
plan-burn-in-estimate = लगभग { $hours } घंटे
plan-takes = लेता है
alerts-change = { $name } बदलें
alerts-remove-title = { $name } हटाएं?
alerts-remove-body = सर्वर वहां सूचनाएं भेजना बंद कर देता है. इसकी सेटिंग्स और रहस्य हटा दिए गए हैं।
alerts-needs-fields = वे फ़ील्ड भरें जो वैकल्पिक नहीं हैं।
alerts-needs-event = भेजने के लिए कम से कम एक चीज़ पर निशान लगाएं.
alerts-summary-needs-service = पहले एक सेवा जोड़ें
alerts-allow-lan = स्थानीय नेटवर्क की अनुमति दें
alerts-allow-lan-warning = स्व-होस्ट किए गए ntfy, Gotify, webhooks या मेल रिले के लिए निजी LAN पते (RFC1918 / ULA) पर डिलीवरी की अनुमति देता है। लूपबैक और लिंक-स्थानीय पते अवरुद्ध रहते हैं।
settings-maintenance-description = लॉग, बैकअप, पुनरारंभ करें और बंद करें।
disk-checks-hdd = हार्ड डिस्क
disk-checks-ssd = SSDs
disk-checks-temperature-hint = गर्म चेतावनी; बहुत गर्म होना एक त्रुटि है.
disk-checks-warm = गरम
disk-checks-hot = बहुत गर्म
disk-checks-invalid = गर्म तापमान बहुत गर्म से कम, 25 और 95 डिग्री सेल्सियस के बीच होना चाहिए।
disk-test-quick = जल्दी
disk-test-full = भरा हुआ
disk-test-passed = उत्तीर्ण
disk-test-just-now = बस अब
disk-test-hours-ago = { $hours ->
    [one]एक घंटे पहले
   *[other]{ $hours } घंटे पहले
}
disk-test-days-ago = { $days } दिन पहले


## Power: UPS, power button, disk spin-down
power-title = पावर
power-description = जब बिजली गुल हो जाती है तो क्या होता है, पावर बटन क्या करता है और निष्क्रिय होने पर हार्ड ड्राइव आराम करती है।
power-unavailable = पावर सेटिंग्स अनुपलब्ध हैं
power-ups = UPS
power-ups-off-hint = यूपीएस छोटी बिजली कटौती के दौरान भी सर्वर को चालू रखता है और इसकी बैटरी खत्म होने से पहले इसे साफ-साफ बंद कर देता है।
power-ups-unreachable = सर्वर यूपीएस तक नहीं पहुंच सकता
power-ups-state-mains = मुख्य शक्ति पर
power-ups-state-battery = बैटरी पर
power-ups-state-low = बैटरी कम
power-ups-state-unknown = राज्य अज्ञात
power-ups-charge = { $n }% चार्ज किया गया
power-ups-runtime = बैटरी पर लगभग { $n } मिनट
power-ups-badge-mains = मेन्स
power-ups-badge-battery = बैटरी पर
power-ups-badge-low = बैटरी कम
power-ups-badge-unknown = अज्ञात
power-ups-badge-unreachable = पहुंच योग्य नहीं है
power-ups-shutting-down = बंद करना
power-ups-replace = बैटरी बदलो
power-ups-set-up = स्थापित करना…
power-ups-change = परिवर्तन…
power-ups-title = UPS
power-ups-connection = सर्वर यूपीएस को कैसे पढ़ता है
power-ups-mode-off = कोई यूपीएस नहीं
power-ups-mode-usb = USB केबल
power-ups-mode-network = नेटवर्क पर
power-ups-mode-off-hint = सर्वर यूपीएस नहीं देखता है.
power-ups-mode-usb-hint = यूपीएस की USB केबल को इस सर्वर में प्लग किया गया है। अधिकांश एपीसी, साइबरपावर और ईटन मॉडल काम करते हैं।
power-ups-mode-network-hint = एक अन्य मशीन (एनएएस, राउटर या अन्य सर्वर) यूपीएस से जुड़ी होती है और इसे एनयूटी के साथ साझा करती है।
power-ups-host = यूपीएस साझा करने वाली मशीन
power-ups-port = पत्तन
power-ups-name = उस मशीन पर यूपीएस का नाम
power-ups-name-hint = अक्सर "ऊपर"। अन्य मशीन की सेटिंग्स इसे दिखाती हैं।
power-ups-user = उपयोगकर्ता
power-ups-password = पासवर्ड
power-ups-rules = बैटरी बंद करें
power-ups-rules-hint = जैसे ही इनमें से कोई भी पहुँचता है, सर्वर साफ़ तौर से बंद हो जाता है। ऐप्स और शेयर सबसे पहले बंद होते हैं.
power-ups-rule-charge = जब बैटरी डाउन हो जाए
power-ups-rule-runtime = जब बैटरी इतनी देर तक बची रहे
power-ups-rule-after = के लिए बैटरी पर चलने के बाद
power-ups-rule-off = कभी नहीं
power-ups-no-rule = बिना किसी नियम के, सर्वर तब तक चलता रहता है जब तक कि यूपीएस स्वयं बिजली नहीं काट देता।
power-ups-computers = एक ही यूपीएस पर कंप्यूटर
power-ups-computers-hint = इन युग्मित कंप्यूटरों को भी सर्वर से थोड़ा पहले बंद करने के लिए कहा जाता है। अपनी बैटरी से चलने वाला लैपटॉप चालू रहता है।
power-ups-computers-none = अभी तक कोई युग्मित कंप्यूटर नहीं है.
power-ups-share = इस यूपीएस को नेटवर्क पर साझा करें
power-ups-share-hint = उसी यूपीएस पर अन्य मशीनें इसे देख सकती हैं और समय पर बंद हो सकती हैं (एनयूटी, पोर्ट 3493)।
power-ups-share-server = सर्वर
power-ups-share-ups = यूपीएस का नाम
power-ups-share-after-save = सेव करते ही पता और पासवर्ड यहां दिखाई देगा।
power-ups-save = सहेजें
power-ups-saved = यूपीएस सेटिंग्स सहेजी गईं
power-ups-turned-off = सर्वर अब यूपीएस नहीं देखता है
power-button = बिजली का बटन
power-button-hint = एक लघु प्रेस क्या करती है. इसे दबाकर रखने से सर्वर हमेशा बंद हो जाता है।
power-button-poweroff = बंद करें
power-button-reboot = पुनः आरंभ करें
power-button-ignore = कुछ नहीं
power-spin-down = निष्क्रिय हार्ड ड्राइव को स्पिन करें
power-spin-down-hint = बाकी हार्ड ड्राइव कम बिजली का उपयोग करती हैं और ठंडी चलती हैं। विश्राम के बाद खुलने वाली पहली फ़ाइल में कुछ सेकंड लगते हैं।
power-spin-down-none = स्पिन करने के लिए कोई हार्ड ड्राइव नहीं हैं; एसएसडी को आराम की जरूरत नहीं है।
power-spin-never = कभी नहीं
power-minutes = { $n } मि
power-hours = { $n ->
    [one]1 घंटा
   *[other]{ $n } घंटे
}
power-disk-default = डिफ़ॉल्ट ({ $time })
power-disk-spin-down = { $disk } के लिए स्पिन-डाउन
power-disk-asleep = आराम
power-disk-refused = यह ड्राइव स्पिन-डाउन टाइमर स्वीकार नहीं करता है
power-save = पावर सेटिंग्स सहेजें
power-saved = पावर सेटिंग्स सहेजी गईं
power-not-saved = पावर सेटिंग्स सहेजी नहीं गईं
disk-asleep = आराम

## Settings backup
config-backup = सेटिंग्स बैकअप
config-backup-hint = खातों, शेयरों, पूलों, ऐप्स और सूचनाओं को एक एन्क्रिप्टेड फ़ाइल में सहेजता है, इसलिए एक नई सिस्टम डिस्क को उसी तरह सेट किया जा सकता है। पूल में फ़ाइलें शामिल नहीं हैं.
config-backup-download = डाउनलोड करना…
config-backup-title = एक सेटिंग बैकअप डाउनलोड करें
config-backup-intro = फ़ाइल को एन्क्रिप्ट करने के लिए एक पासफ़्रेज़ चुनें। पुनर्स्थापित करने के लिए आपको इसकी आवश्यकता होगी; कोई भी इसे आपके लिए पुनर्प्राप्त नहीं कर सकता.
config-backup-passphrase = पासफ़्रेज़
config-backup-passphrase-hint = कम से कम 12 अक्षर. कुछ असंबद्ध शब्द अच्छा काम करते हैं।
config-backup-confirm = पासफ़्रेज़ फिर से
config-backup-password = आपका वर्तमान पासवर्ड
config-backup-short = कम से कम 12 अक्षरों का प्रयोग करें.
config-backup-differ = पासफ़्रेज़ मेल नहीं खाते.
config-backup-done = सेटिंग्स बैकअप डाउनलोड हो गया
config-backup-done-hint = इसे इस सर्वर के अलावा इसके पासफ़्रेज़ के साथ कहीं और रखें।

## Restore at setup
setup-restore-question = पुराने सिस्टम डिस्क से आगे बढ़ रहे हैं?
setup-restore = सेटिंग्स बैकअप पुनर्स्थापित करें
setup-restore-again = बैकअप को दोबारा पुनर्स्थापित करें
setup-restore-discard = अपूर्ण पुनर्स्थापना को त्यागें
setup-restore-discarded = अधूरा पुनर्स्थापन छोड़ दिया गया है। इसके ताल बने रहते हैं; जब तक आप उन्हें दोबारा सेट नहीं करते तब तक इसके शेयर बंद रहेंगे। अभी सर्वर सेट करें.
restore-title = सेटिंग्स बैकअप पुनर्स्थापित करें
restore-intro = इस सर्वर को वैसे ही सेट करें जैसे वह था: खाते, शेयर, पूल, ऐप्स और सूचनाएं फ़ाइल से वापस आती हैं।
restore-file = सेटिंग्स बैकअप फ़ाइल
restore-pick-file = बैकअप फ़ाइल चुनें.
restore-passphrase = बैकअप पासफ़्रेज़
restore-read = बैकअप पढ़ें
restore-reading = पढ़ना…
restore-new-instead = इसके बजाय नए सिरे से शुरुआत करें
restore-check-title = इस बैकअप को पुनर्स्थापित करें?
restore-check-intro = { $server }, { $date } पर सहेजा गया।
restore-accounts = हिसाब किताब
restore-admin = { $name } (प्रशासक)
restore-pools = ताल
restore-shares = शेयरों
restore-apps = ऐप्स
restore-notifications = सूचनाएँ
restore-ups = UPS
restore-none = कोई नहीं
restore-apply = पुनर्स्थापित करें
restore-restoring = पुनर्स्थापित किया जा रहा है...
restore-done-title = सेटिंग्स पुनर्स्थापित की गईं
restore-done-intro = अपने खाते के पुराने पासवर्ड से साइन इन करें।
restore-apps-starting = { $apps } (प्रारंभ, जिसमें कुछ मिनट लग सकते हैं)
restore-needs-attention = आपका ध्यान चाहिए
restore-pair-again = युग्मित कंप्यूटरों और लिंक किए गए सर्वरों को फिर से युग्मित करने की आवश्यकता है।
restore-sign-in = साइन इन करें
restore-back = वापस
restore-choose = फाइलें चुनें…
restore-no-file = कोई फ़ाइल चुना नही
power-drives = { $n ->
    [one]1 हार्ड ड्राइव
   *[other]{ $n } हार्ड ड्राइव
}
power-drives-own = { $n } के साथ{ $n ->
    [one]इसकी अपनी सेटिंग है
   *[other]उनकी अपनी सेटिंग
}
power-drives-resting = { $n } अब आराम कर रहा है
power-disk-pool = पूल { $pool }
power-ups-show = पासवर्ड दिखाए
power-ups-hide = पासवर्ड छिपाएं
power-ups-copy = पासवर्ड कॉपी करें
power-ups-copied = पासवर्ड कॉपी किया गया
restore-connect-first = शुरू करने से पहले अपने पूल की डिस्क को कनेक्ट करें: जिन पूल की डिस्क कनेक्ट नहीं हैं, उन्हें उनके शेयरों के साथ छोड़ दिया जाता है।
restore-pool-found = डिस्क मिली
restore-pool-missing = डिस्क कनेक्ट नहीं हैं
restore-pool-array = सेटअप के बाद पुनः अपनाएँ
restore-pool-restored = restored
restore-pool-skipped = बहाल नहीं किया गया
restore-disks-missing = { $pools } की डिस्क कनेक्ट नहीं हैं
restore-disks-missing-hint = उन्हें कनेक्ट करें और बैकअप को दोबारा पढ़ें, या उनके बिना पुनर्स्थापित करें और बाद में उन्हें आयात से आयात करें।
restore-pool-not-connected = पूल { $pool } को पुनर्स्थापित नहीं किया गया क्योंकि इसकी डिस्क कनेक्ट नहीं हैं। उन्हें कनेक्ट करें, फिर इसे आयात से जोड़ें।
restore-array-again = जब आप इसे आयात से दोबारा अपनाते हैं तो ऐरे { $pool } वापस आ जाता है।
restore-pool-failed = पूल { $pool } आयात नहीं किया जा सका ({ $why })।
config-backup-done-file = { $file } के रूप में सहेजा गया।
burn-in-badge-incomplete = बर्न-इन अधूरा
burn-in-result-incomplete = बर्न-इन अधूरा
restore-pool-other-system = किसी अन्य सिस्टम द्वारा उपयोग किया जाता है
restore-pool-imported = पहले से ही यहाँ
restore-pool-conflict = नाम पहले से ही उपयोग में है
restore-pool-conflict-notice = समान नाम वाला एक अलग पूल जुड़ा हुआ है ({ $pools })। इसे डिस्कनेक्ट करें, फिर बैकअप दोबारा पढ़ें।
restore-pool-not-approved = पूल { $pool } आयात नहीं किया गया क्योंकि इसे चुना नहीं गया था। आप इसे बाद में आयात से जोड़ सकते हैं.
restore-approve-title = पूल का अंतिम बार किसी अन्य सिस्टम द्वारा उपयोग किया गया
restore-approve-hint = सुनिश्चित करें कि इन पूलों को आयात करने से पहले अन्य सिस्टम बंद है। यदि आप अनिश्चित हैं तो आप उन्हें बाद में आयात कर सकते हैं।
restore-approve-pool = आयात { $pool }

## Network
net-title = नेटवर्क
net-description = सर्वर का नाम, घरेलू नेटवर्क से उसका कनेक्शन और आप अन्यत्र से उस तक कैसे पहुँचते हैं।
net-unavailable = नेटवर्क सेटिंग्स अनुपलब्ध हैं
net-name-title = नाम
net-name-hint = होम नेटवर्क पर कंप्यूटर इस तक { $host } के रूप में पहुंचते हैं।
net-rename = नाम बदलें...
net-rename-title = सर्वर का नाम बदलें
net-rename-name = नया नाम
net-rename-hint = छोटे अक्षर, अंक और हाइफ़न, जैसे "अटारी"।
net-rename-effect-address = डैशबोर्ड नए नाम पर चला जाता है; आप वहां दोबारा साइन इन करें.
net-rename-effect-certificate = सर्वर को एक नया प्रमाणपत्र मिलता है. जिन ब्राउज़रों ने पुराने ब्राउज़र पर भरोसा किया था उन्हें अगली स्क्रीन पर पेश किए गए नए ब्राउज़र की आवश्यकता है।
net-rename-effect-devices = युग्मित कंप्यूटर जो चालू हैं स्वचालित रूप से स्विच हो जाते हैं; जो बंद हैं उन्हें दोबारा जोड़ा जाना चाहिए।
net-renamed-title = सर्वर अब { $name } है
net-renamed-body = डैशबोर्ड को { $host } पर खोलें। युग्मित कम्प्यूटरों के बारे में बताया गया है।
net-renamed-ca = यदि आपका ब्राउज़र पुराने प्रमाणपत्र पर भरोसा करता है, तो नया प्रमाणपत्र डाउनलोड करें और उसी तरह उस पर भरोसा करें।
net-renamed-download = नया प्रमाणपत्र डाउनलोड करें
net-renamed-open = { $host } खोलें
net-interfaces = कनेक्शन
net-interfaces-hint = सर्वर को आपके होम नेटवर्क में कैसे प्लग किया जाता है। परिवर्तन के बाद आपके पास इसे रखने के लिए दो मिनट का समय होता है, अन्यथा यह पूर्ववत हो जाता है।
net-primary = मुख्य संबंध
net-settings = सेटिंग्स…
net-remove = निकालना…
net-remove-title = { $name } हटाएं?
net-kind-ethernet = तारयुक्त
net-kind-wifi = Wi-Fi
net-kind-bond = गहरा संबंध
net-kind-bridge = पुल
net-kind-vlan = VLAN
net-kind-wireguard = वायरगार्ड
net-state-connected = कनेक्टेड
net-state-connecting = कनेक्ट
net-state-disconnected = जुड़े नहीं हैं
net-state-unavailable = कोई केबल नहीं
net-state-unmanaged = अन्यत्र प्रबंधित
net-gbps = { $n } जीबी/एस
net-mbps = { $n } एमबी/एस
net-port-of = { $name } का भाग
net-ports = पोर्ट { $ports }
net-vlan-on = वीएलएएन { $id } पर { $parent }
net-auto = स्वचालित
net-fixed = तय
net-off = बंद
net-address = पता
net-address-hint = इसके उपसर्ग के साथ, जैसे 192.168.1.20/24।
net-gateway = द्वार
net-dns = DNS सर्वर
net-dns-override = DNS सर्वर (वैकल्पिक)
net-dns-hint = अल्पविराम से अलग किया गया. खाली: राउटर का.
net-auto-hint = राउटर पता (DHCP) देता है। इसे वैसा ही रखने के लिए इसे वहां आरक्षित करें।
net-v6-off-hint = सर्वर इस कनेक्शन पर IPv6 का उपयोग नहीं करेगा.
net-mtu = MTU
net-mtu-hint = स्वचालित के लिए खाली. जंबो फ़्रेम के लिए 9000, यदि नेटवर्क पर प्रत्येक डिवाइस उनका समर्थन करता है।
net-revert-note = यदि डैशबोर्ड बाद में सर्वर तक नहीं पहुंच पाता है, तो पुरानी सेटिंग्स दो मिनट के बाद अपने आप वापस आ जाती हैं।
net-address-title = { $name } की सेटिंग्स
net-review-title = नेटवर्क बदलें?
net-apply = लागू करें
net-applied = लागू. इस पृष्ठ से दो मिनट के भीतर परिवर्तन रखें.
net-bond-add = दो केबलों का एक साथ उपयोग करें...
net-bond-title = केबलों का एक साथ उपयोग करें ({ $name })
net-bond-mode = तरीका
net-bond-active-backup = फ़ेलओवर
net-bond-lacp = लिंक एकत्रीकरण (एलएसीपी)
net-bond-balance-alb = भार का संतुलन
net-bond-active-backup-hint = एक केबल यातायात को वहन करती है; असफल होने पर दूसरा कार्यभार संभाल लेता है। किसी भी स्विच के साथ काम करता है.
net-bond-lacp-hint = अधिक बैंडविड्थ के लिए केबल एक साथ काम करते हैं। स्विच को LACP का समर्थन करना चाहिए और इन पोर्ट के लिए इसे चालू रखना चाहिए।
net-bond-balance-alb-hint = स्विच समर्थन के बिना केबलों पर ट्रैफ़िक फैलाता है।
net-bond-members = कनेक्शन
net-vlan-add = एक वीएलएएन जोड़ें...
net-vlan-title = एक वीएलएएन जोड़ें
net-vlan-parent = चालू
net-vlan-id = VLAN ID
net-vlan-id-hint = 1 से 4094, जैसा कि आपके स्विच पर सेट है।
net-share-title = वीएम और ऐप्स के साथ साझा करना
net-share-description = वायर्ड कनेक्शन पर एक ब्रिज वर्चुअल मशीनों और ऐप्स को होम नेटवर्क पर अपने स्वयं के पते देता है।
net-share = वीएम और ऐप्स के साथ नेटवर्क कनेक्शन साझा करें
net-share-on = पुल { $name } पर { $port }।
net-share-off = बंद। वीएम अपने निजी नेटवर्क का उपयोग करते हैं।
net-share-title-dialog = नेटवर्क कनेक्शन साझा करें?
net-share-confirm = साझा
net-share-stop-title = नेटवर्क कनेक्शन साझा करना बंद करें?
net-share-stop = साझा करना बंद
net-pending-title = नई नेटवर्क सेटिंग रखें?
net-pending-body = परिवर्तित: { $what }. यदि आप उन्हें नहीं रखते हैं, तो पुरानी सेटिंग्स { $time } में वापस आ जाती हैं।
net-reconnecting = सर्वर से पुनः कनेक्ट हो रहा है...
net-keep = रखना
net-undo = पूर्ववत करें
net-kept = नई नेटवर्क सेटिंग रखी गई हैं
net-undone = पुरानी नेटवर्क सेटिंग वापस आ गई हैं
net-decide-failed = वह काम नहीं आया
net-tailscale-title = टेलस्केल के साथ कहीं से भी उस तक पहुंचें
net-tailscale-hint = टेलस्केल ऐप इंस्टॉल करें: सर्वर राउटर पर पोर्ट खोले बिना आपके टेलनेट से जुड़ जाता है।
net-tailscale-open = टेलस्केल प्राप्त करें...
plan-net-interface = संबंध
plan-net-fixed = { $address }, गेटवे { $gateway }
plan-net-bond = गहरा संबंध
plan-net-address-from = का पता लेता है
plan-net-bridge = पुल
plan-net-bridge-detail = { $port } पर सर्वर का कनेक्शन एक साझा ब्रिज ({ $name }) पर चलता है।
plan-net-remove = निकालता है
plan-net-ports-back = { $ports } अपने स्वयं के कनेक्शन वापस प्राप्त करें
plan-net-cuts-off = यह कनेक्शन डैशबोर्ड को ले जाता है: परिवर्तन किए जाने पर यह एक पल के लिए गिर जाता है।
plan-net-revert = यदि डैशबोर्ड बाद में सर्वर तक नहीं पहुंच पाता है, तो पुरानी सेटिंग्स { $seconds } सेकंड के बाद वापस आ जाती हैं।

## VPN
vpn-title = VPN (वायरगार्ड)
vpn-description = घर से दूर सर्वर तक पहुंचें. युग्मित कंप्यूटर स्वचालित रूप से कनेक्ट होते हैं; यहां फ़ोन और अन्य लैपटॉप जोड़ें।
vpn-unavailable = VPN सेटिंग्स अनुपलब्ध हैं
vpn-off = बंद
vpn-off-hint = कहीं से भी डैशबोर्ड, शेयर और ऐप्स तक पहुंचने के लिए इसे चालू करें।
vpn-set-up = स्थापित करना…
vpn-change = परिवर्तन…
vpn-on = { $endpoint } पर चालू
vpn-reach-server = साथी इसी सर्वर तक पहुंचते हैं.
vpn-reach-lan = सहकर्मी इस सर्वर और होम नेटवर्क ({ $networks }) तक पहुंचते हैं।
vpn-not-running = नहीं चल रहा है
vpn-router = अपने राउटर पर पोर्ट अग्रेषित करें
vpn-router-hint = अपने राउटर पर UDP पोर्ट { $port } को इस सर्वर पर अग्रेषित करें, अन्यथा सहकर्मी बाहर से कनेक्ट नहीं हो पाएंगे।
vpn-add = फ़ोन या लैपटॉप जोड़ें…
vpn-peer-name = नाम
vpn-peer-name-placeholder = अन्ना का फ़ोन
vpn-add-hint = अगली स्क्रीन वायरगार्ड ऐप के लिए एक बार QR code दिखाती है।
vpn-add-create = बनाएँ
vpn-added-title = कनेक्ट करें { $name }
vpn-added-scan = वायरगार्ड ऐप में, एक सुरंग जोड़ें और इस कोड को स्कैन करें, या फ़ाइल आयात करें।
vpn-added-once = यह कोड डिवाइस की निजी कुंजी रखता है। यह अभी ही दिखाया गया है; सर्वर इसे नहीं रखता.
vpn-added-download = फ़ाइल डाउनलोड करें
vpn-added-done = पूर्ण
vpn-qr = वायरगार्ड कॉन्फ़िगरेशन के साथ QR code
vpn-peer-seen = अंतिम बार देखा गया { $when }
vpn-peer-never = कभी जुड़ा नहीं
vpn-peer-paired = युग्मित कंप्यूटर
vpn-peer-remove = हटाएँ
vpn-peer-remove-title = { $name } को VPN से हटाएं?
vpn-peer-removed = { $name } को VPN से हटा दिया गया
vpn-no-peers = अभी तक कोई फ़ोन या लैपटॉप नहीं
vpn-no-peers-hint = इसका QR code प्राप्त करने के लिए एक जोड़ें।
vpn-settings-title = VPN
vpn-settings-save = सहेजें
vpn-settings-saved = VPN सेटिंग्स सहेजी गईं
vpn-enabled = VPN चालू
vpn-endpoint = आपके घर का इंटरनेट पता
vpn-endpoint-hint = फ़ोन डायल का नाम या पता, जैसे गतिशील DNS नाम। इसे आपके राउटर तक पहुंचना चाहिए.
vpn-port = पत्तन
vpn-port-hint = राउटर पर अग्रेषित करने के लिए UDP पोर्ट। 51820 सामान्य है.
vpn-lan = होम नेटवर्क तक भी पहुंचें
vpn-lan-hint = सहकर्मी केवल इस सर्वर का ही नहीं, बल्कि घर पर प्रिंटर, राउटर और अन्य उपकरणों का भी उपयोग कर सकते हैं।
plan-vpn-on = { $endpoint } पर चालू:{ $port }
plan-vpn-off = बंद; हर सहकर्मी अलग हो जाता है
plan-vpn-lan-yes = हाँ, इस सर्वर के माध्यम से
plan-vpn-lan-no = नहीं, यह सर्वर केवल
net-advanced = उन्नत
net-rename-confirm = नाम बदलें
net-share-explain = सर्वर का वायर्ड कनेक्शन एक साझा ब्रिज पर चलता है, इसलिए वर्चुअल मशीन और ऐप्स सीधे होम नेटवर्क से जुड़ सकते हैं।
net-share-effect-move = सर्वर अपना पता रखता है; राउटर वही डिवाइस देखता है.
net-share-effect-drop = परिवर्तन करते समय डैशबोर्ड एक पल के लिए गिर जाता है।
net-share-effect-vms = "होम नेटवर्क" पर सेट किए गए वीएम और ऐप्स आपके राउटर से पते प्राप्त करते हैं।
vpn-peers = फ़ोन और लैपटॉप
vpn-peer-remove-button = निकालना…
nav-automation = स्वचालन

## Virtual machines

nav-vms = आभाषी दुनिया
nav-system-devices = सिस्टम उपकरण
vms-title = आभाषी दुनिया
vms-description = { $count ->
    [0]इस सर्वर पर Windows, Linux और अन्य सिस्टम चलाएँ
   *[other]{ $count } का { $running } चल रहा है
}
vms-machines = मशीनों
vms-library = ISO पुस्तकालय
vms-new = नया वीएम
vms-unavailable = वर्चुअल मशीनें अनुपलब्ध हैं
vms-no-kvm = यह सर्वर वर्चुअल मशीन नहीं चला सकता
vms-none = अभी तक कोई वर्चुअल मशीन नहीं है
vms-none-hint = ISO लाइब्रेरी में इंस्टॉलर छवि से एक बनाएं।
vms-need-pool = वर्चुअल मशीनें एक पूल पर रहती हैं। पहले एक पूल बनाएं.
vms-jobs = प्रगति में
vms-templates = टेम्पलेट्स
vms-templates-hint = नए वीएम के लिए शुरुआती बिंदु। टेम्प्लेट प्रारंभ नहीं किए जा सकते.
vms-autostart-badge = सर्वर से प्रारंभ होता है
vm-size = { $cpus ->
    [one]1 CPU
   *[other]{ $cpus } सीपीयू
}· { $memory }
vm-state-running = चल रहा है
vm-state-paused = रोका गया
vm-state-shuttingDown = बंद करना
vm-state-stopped = बंद
vm-state-crashed = दुर्घटनाग्रस्त
vm-state-unavailable = अनुपलब्ध
vm-os-windows11 = Windows 11
vm-os-linux = Linux
vm-os-generic = अन्य प्रणाली
vm-os-windows11-hint = UEFI Secure Boot, एक TPM और VirtIO ड्राइवरों के साथ
vm-os-linux-hint = तेज़ गुणी उपकरण जो हर मौजूदा वितरण का समर्थन करता है
vm-os-generic-hint = नकली उपकरण जो अतिरिक्त ड्राइवर के बिना काम करते हैं
vm-template = खाका
vm-back = वर्चुअल मशीनों पर वापस जाएँ
vm-unavailable = यह वर्चुअल मशीन अनुपलब्ध है
vm-tabs = आभासी मशीन
vm-tab-overview = अवलोकन
vm-tab-console = स्क्रीन
vm-tab-hardware = हार्डवेयर
vm-tab-snapshots = स्नैपशॉट्स
vm-tab-backups = बैकअप
vm-tab-logs = लॉग्स
vm-tab-settings = सेटिंग्स
vm-about = परिचय
vm-addresses = नेटवर्क पते
vm-no-address = अभी तक कोई पता नहीं बताया गया
vm-overview-stopped = वीएम चलने के दौरान लाइव आंकड़े दिखाई देते हैं।
vm-change = परिवर्तन…
vm-remove = हटाएँ
vm-save = सहेजें
vm-saved = सहेजा गया
vm-next = अगला
vm-working = कार्यरत…
vm-used-by = { $vms } द्वारा प्रयुक्त
vm-rate = { $rate }/s
vm-plan-vm = आभासी मशीन
vm-name = नाम
vm-name-hint = एक अक्षर से शुरू होने वाले छोटे अक्षर, अंक और डैश।
vm-name-invalid = एक अक्षर से शुरू करते हुए छोटे अक्षरों, अंकों और डैश का उपयोग करें।
vm-name-taken = इस नाम का एक VM मौजूद है.
vm-pool = पूल
vm-pool-hint = VM की डिस्क, फ़र्मवेयर सेटिंग्स और TPM यहां रखी गई हैं, इसलिए स्नैपशॉट और बैकअप में वे शामिल हैं।
vm-deleted = { $name } हटा दिया गया

## Power

vm-action-start = प्रारंभ करें
vm-action-shutdown = बंद करें
vm-action-reboot = पुनः आरंभ करें
vm-action-pause = रोकें
vm-action-resume = जारी रखें
vm-action-force-off = मजबूरन बंद
vm-action-reset = रीसेट करें
vm-power-done-start = { $name } प्रारंभ हो रहा है
vm-power-done-shutdown = { $name } बंद हो रहा है
vm-power-done-reboot = { $name } पुनः प्रारंभ हो रहा है
vm-power-done-pause = { $name } रुका हुआ है
vm-power-done-resume = { $name } फिर से चल रहा है
vm-power-done-force-off = { $name } बंद कर दिया गया था
vm-power-done-reset = { $name } रीसेट किया गया था
vm-power-failed = { $name } ने उस पर कोई प्रतिक्रिया नहीं दी
vm-force-off-title = बलपूर्वक { $name } बंद करें?
vm-force-off-body = यह बिजली का तार खींचने जैसा है. VM में सहेजा न गया कार्य खो गया है, और इसके फ़ाइल सिस्टम को अगली शुरुआत में जाँचने की आवश्यकता हो सकती है।

## Live figures

vm-stat-cpu = CPU
vm-stat-cpu-detail = { $count ->
    [one]इसके आभासी CPU का
   *[other]इसके { $count } वर्चुअल सीपीयू का
}
vm-stat-memory = याद
vm-stat-memory-detail = { $total } का
vm-stat-disk = डिस्क
vm-stat-disk-detail = { $read }/s पढ़ें · { $write }/s लिखें
vm-stat-network = नेटवर्क
vm-stat-network-detail = ↓ { $down }/s · ↑ { $up }/s

## Screen

vm-console-idle = जुड़े नहीं हैं
vm-console-connecting = कनेक्ट हो रहा है…
vm-console-connected = कनेक्टेड
vm-console-closed = डिस्कनेक्ट किया गया
vm-console-failed = कनेक्शन टूट गया
vm-console-off = वीएम बंद है
vm-console-lost = VM की स्क्रीन से कनेक्शन टूट गया।
vm-console-stopped = इसकी स्क्रीन देखने के लिए VM को प्रारंभ करें।
vm-console-cad = Ctrl+Alt+Del
vm-console-fullscreen = पूर्ण स्क्रीन
vm-console-reconnect = रिकनेक्ट
vm-console-hint = स्क्रीन को डैशबोर्ड के सुरक्षित कनेक्शन के माध्यम से रिले किया जाता है। टाइप करने के लिए इसे क्लिक करें; जब तक आप बाहर क्लिक नहीं करते तब तक कुंजियाँ VM तक जाती रहती हैं।

## Hardware

vm-hw-stop-first = VM का हार्डवेयर बदलने के लिए उसे बंद करें। जब यह चलता है तो आप CD/DVD ड्राइव और यदि यह समायोज्य है तो मेमोरी को बदल सकते हैं।
vm-hw-processor = प्रोसेसर और मेमोरी
vm-hw-cpu-value = { $count ->
    [one]1 आभासी CPU
   *[other]{ $count } वर्चुअल सीपीयू
}
vm-hw-topology = { $sockets } सॉकेट × { $cores } कोर × { $threads } धागे
vm-hw-pinned = { $cpus } पर पिन किया गया
vm-hw-balloon-on = समायोज्य, { $current } से शुरू होता है
vm-hw-balloon-off = निश्चित आकार
vm-hw-hugepages = विशाल पन्ने
vm-hw-tpm-on = TPM 2.0
vm-hw-tpm-off = नहीं TPM
vm-hw-storage = डिस्क और ड्राइव
vm-hw-disk-volume = { $id } · { $size }
vm-hw-disk-physical = { $id } · { $model }
vm-hw-disk-used = { $used } का उपयोग पूल पर किया जाता है
vm-hw-grow = बढ़ना…
vm-hw-passthrough = भौतिक डिस्क
vm-hw-cdrom = सीडी/DVD ड्राइव
vm-hw-cdrom-empty = खाली
vm-hw-cdrom-live = VM के चलने के दौरान डिस्क को बदलना वास्तविक ड्राइव में इसे स्वैप करने जैसा है।
vm-hw-cdrom-add = ड्राइव जोड़ें
vm-hw-disk-add = डिस्क जोड़ें
vm-hw-network = नेटवर्क
vm-hw-nic-add = नेटवर्क एडाप्टर जोड़ें
vm-hw-no-network = कोई नेटवर्क एडाप्टर नहीं
vm-hw-mac-auto = MAC स्वचालित रूप से चुना गया
vm-hw-passthrough-title = पारित किए गए उपकरण
vm-hw-no-passthrough = कोई PCI या USB डिवाइस नहीं
vm-hw-pci-choose = पीसीआई डिवाइस…
vm-hw-usb-choose = USB डिवाइस…
vm-hw-rom = ROM { $rom }
vm-hw-folders = साझा किए गए फ़ोल्डर
vm-hw-folders-hint = सर्वर शेयर वीएम को वर्टिऑफ़ के साथ माउंट कर सकता है।
vm-hw-no-folders = कोई साझा फ़ोल्डर नहीं
vm-hw-folder-add = साझा फ़ोल्डर जोड़ें
vm-hw-folder-mount = माउंट टैग { $tag }
vm-hw-read-only = केवल पढ़ने योग्य
vm-hw-apply = लागू करें
vm-hw-done = { $name } बदल दिया गया
vm-hw-cpu-title = { $name } का प्रोसेसर
vm-hw-memory-title = { $name } की स्मृति
vm-hw-firmware-title = { $name } का फर्मवेयर
vm-hw-disk-resize = डिस्क बढ़ाएँ
vm-hw-disk-remove = इस डिस्क को { $name } से हटाएं?
vm-hw-cdrom-title = सीडी/DVD ड्राइव
vm-hw-cdrom-remove = यह ड्राइव हटाएँ?
vm-hw-nic-title = नेटवर्क एडेप्टर
vm-hw-nic-remove = यह नेटवर्क एडाप्टर हटाएँ?
vm-hw-pci-title = { $name } के लिए PCI डिवाइस
vm-hw-usb-title = { $name } के लिए USB डिवाइस
vm-hw-folder-remove = इस फ़ोल्डर को साझा करना बंद करें?
vm-firmware = फर्मवेयर
vm-firmware-bios = BIOS
vm-firmware-uefi = UEFI
vm-firmware-uefiSecureBoot = UEFI के साथ Secure Boot
vm-tpm = TPM 2.0
vm-tpm-hint = एक अनुकरणीय TPM, जिसे VM की डिस्क के साथ रखा गया है। Windows 11 को एक की आवश्यकता है।
vm-cpu-sockets = कुर्सियां
vm-cpu-cores = कोर
vm-cpu-threads = प्रति कोर धागे
vm-cpu-total = { $count ->
    [one]1 आभासी CPU
   *[other]{ $count } वर्चुअल सीपीयू
}
vm-cpu-total-host = { $count ->
    [one]1 आभासी CPU
   *[other]{ $count } वर्चुअल सीपीयू
}इस सर्वर का { $host }
vm-cpu-invalid = कम से कम 1 की पूर्ण संख्याएँ दर्ज करें।
vm-cpu-pinning = सीपीयू होस्ट करने के लिए पिन करें
vm-cpu-pinning-hint = वैकल्पिक: { $count } होस्ट सीपीयू चुनें, प्रति वर्चुअल CPU ({ $chosen } चुना गया) में से एक। पिन किए बिना, सर्वर उन्हें स्वतंत्र रूप से शेड्यूल करता है।
vm-cpu-chip = कोर { $core }, सॉकेट { $socket }
vm-cpu-unpin = पिन न करें
vm-memory-max = मेमोरी (GiB)
vm-memory-host = इस सर्वर में { $total } है; { $free } अब निःशुल्क है।
vm-memory-balloon = एडजस्टेबल मेमोरी
vm-memory-balloon-hint = सर्वर उस मेमोरी को वापस ले सकता है जिसका VM उपयोग नहीं कर रहा है।
vm-memory-current = आरंभिक मेमोरी (GiB)
vm-memory-live = तुरंत चल रहे VM पर लागू किया गया।
vm-memory-hugepages = विशाल पन्ने
vm-memory-hugepages-hint = ज़्यादा मांग करने वाले मेहमानों के लिए तेज़ याददाश्त। वीएम चलने के दौरान आरक्षित; समायोज्य मेमोरी के साथ नहीं.
vm-disk-kind = दयालु
vm-disk-kind-volume = पूल पर नई वर्चुअल डिस्क
vm-disk-kind-physical = एक संपूर्ण भौतिक डिस्क
vm-disk-size = आकार (GiB)
vm-disk-size-hint = { $pool } पर स्पेस का उपयोग केवल वीएम लिखते समय किया जाता है।
vm-disk-grow-hint = डिस्क केवल बढ़ सकती हैं. बाद में VM के अंदर विभाजन को बढ़ाएँ।
vm-disk-format = छवि प्रारूप
vm-disk-format-hint = btrfs पूल पर उपयोग किया जाता है। ZFS पूल हमेशा वॉल्यूम का उपयोग करते हैं।
vm-format-raw = कच्चा (सबसे तेज़)
vm-format-qcow2 = qcow2
vm-disk-physical = डिस्क
vm-disk-physical-hint = वीएम इस पर सब कुछ पढ़ और बदल सकता है।
vm-disk-physical-none = कोई भी डिस्क मुफ़्त नहीं है: पूल में डिस्क, सिस्टम डिस्क और आयातित डिस्क को VM को नहीं दिया जा सकता है।
vm-disk-bus = संबंध
vm-bus-virtio = VirtIO (सबसे तेज़)
vm-bus-sata = SATA (ड्राइवरों के बिना काम करता है)
vm-bus-scsi = वर्टियो एससीएसआई
vm-net-mode = नेटवर्क
vm-net-nat = निजी नेटवर्क (NAT)
vm-net-lan = होम नेटवर्क
vm-net-bridge = पुल
vm-net-lan-on = { $iface } के माध्यम से होम नेटवर्क
vm-net-bridge-on = पुल { $bridge }
vm-net-nat-hint = VM सर्वर के माध्यम से इंटरनेट तक पहुंचता है। होम नेटवर्क पर कुछ भी वीएम तक नहीं पहुंच सकता है।
vm-net-lan-hint = VM को आपके राउटर से अपना पता मिलता है। सर्वर स्वयं उस तक इस तरह नहीं पहुंच सकता; अन्य उपकरण कर सकते हैं.
vm-net-bridge-hint = VM सर्वर पर मौजूदा नेटवर्क ब्रिज से जुड़ता है।
vm-net-interface = वायर्ड इंटरफ़ेस
vm-net-uplink = { $name } (सर्वर का कनेक्शन)
vm-net-bridge-name = पुल
vm-net-model = नेटवर्क कार्ड
vm-nic-virtio = VirtIO (सबसे तेज़)
vm-nic-e1000e = Intel e1000e (ड्राइवरों के बिना काम करता है)
vm-net-mac = MAC पता
vm-net-mac-hint = किसी एक को स्वचालित रूप से चुनने के लिए खाली छोड़ दें।
vm-pci-hint = एक IOMMU समूह में डिवाइस केवल एक VM को एक साथ दिए जा सकते हैं, इसलिए किसी एक को चुनने से उसके समूह का चयन होता है। योजना में जानने के लिए और कुछ भी सूचीबद्ध है।
vm-pci-group = IOMMU समूह { $id }
vm-pci-no-group = IOMMU समूह में नहीं
vm-pci-rom = विकल्प ROM (vBIOS)
vm-pci-rom-none = कार्ड का अपना
vm-pci-rom-hint = कुछ GPU को VM में प्रारंभ करने के लिए ROM फ़ाइल की आवश्यकता होती है। ISO लाइब्रेरी में ROM अपलोड करें।
pci-kind-gpu = GPU
pci-kind-audio = ऑडियो
pci-kind-usb = USB नियंत्रक
pci-kind-network = नेटवर्क
pci-kind-storage = संग्रहण
pci-kind-bridge = पुल
pci-kind-other = अन्य
pci-no-driver = कोई ड्राइवर नहीं
pci-host-use = सर्वर को इसकी आवश्यकता है: यह { $use }
vm-usb-none = कोई USB डिवाइस कनेक्ट नहीं हैं.
vm-usb-detail = पोर्ट { $port } पर { $id }
vm-usb-hint = किसी चुने गए डिवाइस का मिलान उसकी आईडी से किया जाता है, इसलिए यह किसी भी पोर्ट पर वीएम का अनुसरण करता है। VM अनप्लग होने पर भी प्रारंभ होता है।
vm-folder-share = साझा
vm-folder-tag = टैग माउंट करें
vm-folder-tag-hint = Linux में: माउंट -t गुण { $tag } /mnt

## Snapshots and copies

vm-snap-title = { $count ->
    [0]कोई स्नैपशॉट नहीं
    [one]1 स्नैपशॉट
   *[other]{ $count } स्नैपशॉट
}
vm-snap-description = एक स्नैपशॉट डिस्क, फ़र्मवेयर सेटिंग्स, TPM और कॉन्फ़िगरेशन को वैसे ही रखता है जैसे वे अभी हैं।
vm-snap-none = कुछ जोखिम भरा प्रयास करने से पहले एक स्नैपशॉट ले लें।
vm-snap-used = { $used } का उपयोग करता है
vm-snap-while-running = दौड़ते समय लिया गया
vm-snap-take = आशुचित्र लें
vm-snap-take-title = { $name } का स्नैपशॉट
vm-snap-taken = { $name } का स्नैपशॉट लिया गया
vm-snap-label = लेबल
vm-snap-label-placeholder = अद्यतन से पहले
vm-snap-running-hint = वीएम चल रहा है: स्नैपशॉट अचानक बिजली कटौती जैसा है। साफ़ करने के लिए पहले इसे बंद करें।
vm-snap-rollback = वापस रोल करें
vm-snap-rollback-title = { $name } को वापस रोल करें?
vm-snap-rollback-hint = VM { $when } पर जैसा था वैसा ही वापस आ जाता है। तब से परिवर्तन खो गए हैं।
vm-snap-rollback-later = { $count ->
    [one]नया स्नैपशॉट भी हटा दिया गया है.
   *[other]{ $count } नए स्नैपशॉट भी हटा दिए जाते हैं।
}
vm-snap-rolled-back = { $name } को वापस ले लिया गया
vm-snap-delete-title = यह स्नैपशॉट हटाएं?
vm-snap-deleted = स्नैपशॉट हटा दिया गया
vm-copies-title = प्रतियां
vm-copies-hint = क्लोन समान डिस्क वाला एक नया VM है। टेम्प्लेट नए वीएम के लिए शुरुआती बिंदु है।
vm-copies-template-hint = इस टेम्पलेट से बने नए वीएम इसकी प्रतियों के रूप में शुरू होते हैं।
vm-copies-clone = क्लोन
vm-copies-clone-hint = नए नेटवर्क पते और पहचान के साथ एक नया वीएम।
vm-copies-clone-button = क्लोन...
vm-copies-clone-title = क्लोन { $name }
vm-copies-template = टेम्पलेट के रूप में सहेजें
vm-copies-template-row-hint = इस तरह के और अधिक वीएम बनाने के लिए एक प्रति जो प्रारंभ नहीं हो सकती।
vm-copies-template-button = टेम्पलेट के रूप में सहेजें
vm-copies-template-title = { $name } से टेम्पलेट
vm-copies-from-template = इस टेम्पलेट से नया VM
vm-copies-from-template-hint = इसकी शुरुआत इस टेम्पलेट के डिस्क और हार्डवेयर से होती है।
vm-copies-new-vm = नया वीएम...
vm-copies-as-template = इसे एक टेम्प्लेट बनाएं
vm-copies-as-template-hint = टेम्प्लेट प्रारंभ नहीं हो सकते; उनसे नए वीएम बनाए जाते हैं।
vm-copies-done = { $name } बनाया गया
vm-copies-dependents = इससे निर्मित: { $vms }
vm-copies-dependents-hint = वे इसके डिस्क ब्लॉक साझा करते हैं, इसलिए इस वीएम को उनके अस्तित्व में रहते हुए हटाया नहीं जा सकता।

## Backups

vm-backup-title = बैकअप
vm-backup-description = प्रत्येक फ़ाइल के लिए SHA-256 के साथ VM की डिस्क, फ़र्मवेयर सेटिंग्स, TPM और पूल पर कॉन्फ़िगरेशन की प्रतियां।
vm-backup-schedule-off = कोई निर्धारित बैकअप नहीं
vm-backup-schedule-daily = हर दिन { $hour } पर पूल "{ $pool }" पर, { $keep } रखते हुए
vm-backup-schedule-weekly = प्रत्येक { $day } को { $hour } पर पूल "{ $pool }" पर, { $keep } रखते हुए
vm-backup-schedule-hint = एक सर्वर जो उस समय बंद था वह चालू होने पर चालू हो जाता है।
vm-backup-schedule-title = { $name } का शेड्यूल किया गया बैकअप
vm-backup-schedule-on = एक शेड्यूल पर बैकअप लें
vm-backup-schedule-saved = शेड्यूल सहेजा गया
vm-backup-frequency = कितनी बार
vm-backup-daily = रोज रोज
vm-backup-weekly = हर हफ्ते
vm-backup-weekday = दिन
vm-backup-hour = समय
vm-backup-keep = रखने के लिए बैकअप
vm-backup-pool = पूल
vm-backup-pool-hint = बैकअप इस पूल के वीएम-बैकअप डेटासेट पर जाते हैं।
vm-backup-same-pool = वीएम के स्वयं के पूल पर बैकअप उस पूल के साथ खो जाते हैं। यदि आपके पास एक पूल है तो दूसरा पूल चुनें।
vm-backup-physical = VM को दी गई भौतिक डिस्क का बैकअप नहीं लिया जाता है।
vm-backup-now = अब समर्थन देना
vm-backup-now-title = बैकअप लें { $name }
vm-backup-started = बैकअप लिया जा रहा है { $name }
vm-backup-list = { $count ->
    [0]कोई बैकअप नहीं
    [one]1 बैकअप
   *[other]{ $count } बैकअप
}
vm-backup-none = अभी तक कोई बैकअप नहीं है.
vm-backup-where = पूल पर "{ $pool }" · { $size }
vm-backup-incomplete = अधूरा
vm-backup-files = { $count ->
    [one]1 फ़ाइल और उसका SHA-256
   *[other]{ $count } फ़ाइलें और उनकी SHA-256
}
vm-backup-restore = पुनर्स्थापित करना…
vm-backup-restore-title = बैकअप पुनर्स्थापित करें
vm-backup-restore-hint = VM को एक नए VM के रूप में पुनर्स्थापित करता है जैसा कि यह { $when } पर था।
vm-backup-restore-name-hint = एक नए नाम का उपयोग करें, या मूल वीएम को उसके अपने नाम के तहत पुनर्स्थापित करने के लिए पहले हटा दें।
vm-backup-restore-started = बहाल किया जा रहा है { $name }
vm-backup-delete-title = यह बैकअप हटाएं?
vm-backup-deleted = बैकअप हटा दिया गया
vm-job-backup = बैकअप लिया जा रहा है { $vm }
vm-job-restore = बहाल किया जा रहा है { $vm }

## Settings

vm-settings-start = प्रारंभ
vm-settings-autostart = सर्वर से प्रारंभ करें
vm-settings-autostart-on = सर्वर से प्रारंभ होता है
vm-settings-autostart-off = सर्वर से प्रारंभ नहीं होता
vm-settings-autostart-hint = सर्वर का स्टोरेज तैयार होने के बाद, वीएम सबसे पहले क्रम में शुरू होते हैं।
vm-settings-autostart-detail = { $order } ऑर्डर करें, फिर अगले VM से पहले { $delay } s का इंतज़ार करें
vm-settings-start-title = प्रारंभ{ $name }
vm-settings-order = आदेश
vm-settings-order-hint = निचला भाग पहले शुरू होता है।
vm-settings-delay = बाद में प्रतीक्षा करें (सेकंड)
vm-settings-delay-hint = अगला वीएम शुरू करने से पहले।
vm-settings-about = इस वीएम के बारे में
vm-settings-no-description = कोई विवरण नहीं
vm-settings-description = विवरण
vm-settings-description-title = विवरण
vm-settings-created = बनाया गया { $when }
vm-settings-is-template = यह एक टेम्पलेट है
vm-settings-make-template = टेम्पलेट में कनवर्ट करें
vm-settings-is-template-hint = इसे प्रारंभ करने के लिए इसे वापस VM में बदलें।
vm-settings-make-template-hint = यह वीएम स्वयं टेम्पलेट बन जाता है; कुछ भी कॉपी नहीं किया गया है. यह अब प्रारंभ नहीं हो सकता, और इससे नए VM बनाए जाते हैं।
vm-settings-template-do = बदलना
vm-settings-template-undo = वीएम बनाएं
vm-settings-template-do-title = { $name } को टेम्पलेट में बदलें?
vm-settings-template-undo-title = { $name } को वापस VM में बदलें?
vm-settings-danger = हटाएँ
vm-settings-delete = इस वीएम को हटाएं
vm-settings-delete-hint = इसके वर्चुअल डिस्क और स्नैपशॉट हटा दिए गए हैं। इसमें दी गई फिजिकल डिस्क को बदला नहीं जाता है। बैकअप रखे जाते हैं.
vm-settings-delete-button = वीएम हटाएं
vm-settings-delete-title = { $name } हटाएं?
vm-logs-empty = अभी तक कुछ भी लॉग नहीं किया गया.
vm-logs-refresh = रीफ़्रेश करें

## New VM

vm-create-title = नई वर्चुअल मशीन
vm-create-step = { $count } का चरण { $step }: { $name }
vm-create-steps = कदम
vm-create-step-os = सिस्टम
vm-create-step-basics = नाम और इंस्टॉलर
vm-create-step-cpu = प्रोसेसर और मेमोरी
vm-create-step-storage = डिस्क
vm-create-step-network = नेटवर्क
vm-create-no-pool = पहले एक पूल बनाएं: वर्चुअल मशीनें एक पूल पर रहती हैं।
vm-create-no-library = पहले ISO लाइब्रेरी में इंस्टॉलर छवियां जोड़ें, या एक खाली ड्राइव के साथ VM बनाएं।
vm-library-open = ISO लाइब्रेरी खोलें
vm-create-iso = इंस्टॉलर छवि
vm-create-no-iso = कोई नहीं (खाली ड्राइव)
vm-create-iso-hint = ISO लाइब्रेरी से.
vm-iso-downloading-name = { $name } (डाउनलोड हो रहा है)
vm-create-drivers-offer = Windows को तेज़ डिस्क और नेटवर्किंग के लिए VirtIO ड्राइवरों की आवश्यकता है।
vm-create-drivers-download = उन्हें डाउनलोड करें
vm-create-drivers-downloading = VirtIO ड्राइवरों को लाइब्रेरी में डाउनलोड करना। वे दूसरी ड्राइव के रूप में जुड़े हुए हैं।
vm-create-drivers-ready = VirtIO ड्राइवर दूसरी ड्राइव के रूप में जुड़े हुए हैं।
vm-create-more-later = पिनिंग, विशाल पेज, पासथ्रू और साझा किए गए फ़ोल्डर वीएम के हार्डवेयर टैब में मौजूद होते हैं।
vm-create-virtio-windows = Windows सेटअप आपके द्वारा VirtIO ड्राइव ("लोड ड्राइवर") से ड्राइवर लोड करने के बाद ही VirtIO डिस्क देखता है।
vm-create-drives = सीडी/DVD ड्राइव: { $isos }
vm-create-review = { $name } बनाएं?
vm-create-confirm = वीएम बनाएं
vm-created = { $name } बनाया गया

## ISO library

vm-lib-title = ISO पुस्तकालय
vm-lib-setup-title = ISO लाइब्रेरी सेट करें
vm-lib-setup-hint = इंस्टॉलर छवियां और GPU ROM एक पूल पर डेटासेट में रखे जाते हैं।
vm-lib-need-pool = पहले एक पूल बनाएं.
vm-lib-setup = स्थापित करना
vm-lib-setup-pool-hint = लाइब्रेरी इस पूल पर डेटासेट वीएम-लाइब्रेरी है।
vm-lib-ready = ISO लाइब्रेरी तैयार है
vm-lib-images = { $count ->
    [0]इंस्टॉलर छवियां
    [one]1 इंस्टॉलर छवि
   *[other]{ $count } इंस्टॉलर छवियाँ
}
vm-lib-description = { $dataset } में रखा गया
vm-lib-empty = लाइब्रेरी खाली है
vm-lib-empty-hint = इस कंप्यूटर से एक ISO अपलोड करें या उसके पते से एक डाउनलोड करें।
vm-lib-upload = अपलोड करें ISO
vm-lib-download = डाउनलोड करें
vm-lib-download-title = एक ISO डाउनलोड करें
vm-lib-url = पता
vm-lib-file-name = के रूप रक्षित करें
vm-lib-file-name-hint = .iso में समाप्त होने वाले अक्षर, अंक, बिंदु और डैश।
vm-lib-sha = अपेक्षित SHA-256 (वैकल्पिक)
vm-lib-sha-hint = डाउनलोड पेज से. यदि छवि भिन्न है तो डाउनलोड विफल हो जाता है।
vm-lib-progress = { $received } का { $total }
vm-lib-verifying = SHA-256 की जाँच हो रही है…
vm-lib-downloading = डाउनलोड
vm-lib-failed = विफल
vm-lib-uploading = अपलोडिंग: { $sent } में से { $total }
vm-lib-uploaded = { $name } जोड़ा गया
vm-lib-upload-failed = { $name } नहीं जोड़ा गया
vm-lib-iso-invalid-name = { $name } लाइब्रेरी द्वारा स्वीकार किया जाने वाला .iso फ़ाइल नाम नहीं है
vm-lib-rom-invalid-name = { $name } एक .rom फ़ाइल नहीं है
vm-lib-source = से
vm-lib-roms = { $count ->
    [0]GPU रोम
    [one]1 GPU ROM
   *[other]{ $count } GPU रोम
}
vm-lib-roms-hint = पास-थ्रू जीपीयू के लिए विकल्प ROM (vBIOS) फ़ाइलें जिन्हें एक, 2 KiB से 4 MiB की आवश्यकता होती है।
vm-lib-roms-empty = कोई ROM फ़ाइलें नहीं
vm-lib-rom-upload = रॉम अपलोड करें
vm-lib-remove-title = { $name } हटाएं?
vm-lib-remove-body = फ़ाइल लाइब्रेरी से हटा दी गई है.
vm-lib-remove-failed = फ़ाइल हटाई नहीं गई थी

## System devices

devices-sys-title = सिस्टम उपकरण
devices-sys-description = हार्डवेयर सर्वर वर्चुअल मशीनों को दे सकता है
devices-sys-save = अगली शुरुआत में आवेदन करें...
devices-sys-save-title = सर्वर प्रारंभ होने का तरीका बदलें?
devices-sys-saved = सहेजा गया. इसे लागू करने के लिए सर्वर को पुनरारंभ करें।
devices-sys-restart = सर्वर पुनरारंभ होने पर ये सेटिंग्स लागू होती हैं।
devices-sys-status = वर्चुअलाइजेशन
devices-sys-iommu-on = IOMMU चालू
devices-sys-iommu-off = IOMMU बंद
devices-sys-iommu-on-hint = { $count } IOMMU समूह। उपकरणों को पार किया जा सकता है।
devices-sys-on = चालू
devices-sys-off = बंद
devices-sys-cpu = प्रोसेसर
devices-sys-kvm-on = हार्डवेयर वर्चुअलाइजेशन चालू है.
devices-sys-iommu-option = VM को इस सर्वर के हार्डवेयर का सीधे उपयोग करने दें
devices-sys-iommu-option-hint = VM को ग्राफ़िक्स कार्ड या नियंत्रक देने की आवश्यकता है। फर्मवेयर में VT-d (या AMD-Vi) की आवश्यकता है।
devices-sys-pci = पीसीआई उपकरण
devices-sys-pci-hint = बूट पर एक डिवाइस को vfio-pci से बांधें ताकि सर्वर का अपना ड्राइवर इसे कभी न ले, जिसकी अधिकांश GPU को आवश्यकता होती है। एक समूह में डिवाइस एक साथ बंधे हुए हैं।
devices-sys-pci-none = कोई भी PCI डिवाइस सूचीबद्ध नहीं किया जा सकता.
devices-sys-group-together = { $count } उपकरण एक साथ बंधे हुए हैं
devices-sys-bind = बूट पर { $name } को vfio-pci से बाइंड करें
devices-sys-usb = USB डिवाइस
devices-sys-usb-hint = VM को उसके हार्डवेयर टैब में एकल USB डिवाइस दें। संपूर्ण USB नियंत्रक देने के लिए, इसे ऊपर बाइंड करें।
devices-sys-isolate = CPU अलगाव
devices-sys-isolate-hint = सर्वर के स्वयं के कार्य को चुने हुए सीपीयू से दूर रखें, ताकि पिन किए गए वीएम बिना किसी बाधा के चलते रहें। सर्वर बाकी रखता है.
devices-sys-isolated = सीपीयू { $cpus } को वीएम के लिए रखा जाता है; सर्वर { $left } रखता है.
devices-sys-isolated-none = वीएम के लिए कोई सीपीयू नहीं रखा गया है।
devices-sys-advanced = उन्नत
devices-sys-acs = एसीएस ओवरराइड
devices-sys-acs-warning = IOMMU समूहों को विभाजित करता है जिन्हें बोर्ड एक साथ रखता है। यह उपकरणों के बीच अलगाव को कमजोर करता है: एक वीएम उन उपकरणों की मेमोरी तक पहुंच सकता है जो सर्वर के साथ रहते हैं। यदि आप इसे समझते हैं और स्वीकार करते हैं तो ही इसका प्रयोग करें।
devices-sys-acs-hint = केवल तभी उपयोग करें जब आप जिस डिवाइस से गुजरना चाहते हैं वह सर्वर के लिए आवश्यक किसी चीज़ के साथ एक समूह साझा करता है।
devices-sys-acs-unsupported = उपलब्ध नहीं: सर्वर के कर्नेल में ACS ओवरराइड पैच शामिल नहीं है।

workloads-title = ऐप्स और वर्चुअल मशीनें
workloads-summary = { $appsTotal } ऐप्स में से { $apps } और { $vmsTotal } VM में से { $vms } चल रहे हैं
overview-vms = आभाषी दुनिया
overview-vms-summary = { $vmsTotal } का { $vms } चल रहा है
weekday-0 = सोमवार
weekday-1 = मंगलवार
weekday-2 = बुधवार
weekday-3 = गुरुवार
weekday-4 = शुक्रवार
weekday-5 = शनिवार
weekday-6 = रविवार
vm-bus-short-virtio = VirtIO
vm-bus-short-sata = SATA
vm-bus-short-scsi = वर्टियो एससीएसआई

## Progress of VM operations
step-changing = बदल रहा है...
step-start = शुरू हो रहा है...
step-shutdown = अतिथि को चुप रहने के लिए कहना...
step-force-off = इसे बंद किया जा रहा है...
step-reboot = पुनः प्रारंभ हो रहा है...
step-reset = रीसेट किया जा रहा है...
step-pause = रुक रहा है...
step-resume = फिर से शुरू हो रहा है...
step-deleting = हटाया जा रहा है...
step-snapshotting = एक स्नैपशॉट ले रहा हूँ...
step-restoring = स्नैपशॉट पर वापस जा रहे हैं...
step-copying = प्रतिलिपि बनाई जा रही है...
step-writing = बूट सेटिंग्स लिख रहा हूँ...
step-signing = कर्नेल छवि का पुनर्निर्माण और हस्ताक्षर करना...
vm-confirm-shutdown = { $name } बंद करें?
vm-confirm-reboot = { $name } को पुनः प्रारंभ करें?
vm-confirm-pause = { $name } रोकें?
vm-confirm-body = अतिथि प्रणाली को स्वयं ऐसा करने के लिए कहा जाता है, जैसे कि उसका पावर बटन दबाया गया हो।
vms-machines-heading = मशीनों
vms-library-line = { $count ->
    [one]1 इंस्टॉलर छवि
   *[other]{ $count } इंस्टॉलर छवियाँ
}· { $free } मुफ़्त
vm-os-on-pool = पूल पर { $os }{ $pool }
vm-logs-title = लकड़ी का लट्ठा
vm-logs-hint = वर्चुअलाइजेशन सेवा से तकनीकी लॉग, नवीनतम अंतिम।
vm-create-choose = जारी रखने के लिए एक चुनें.
vm-cpu-count = वर्चुअल सीपीयू
vm-cpu-topology = सॉकेट, कोर और धागे
vm-settings-stop-first = सबसे पहले VM को बंद करें।
vm-settings-delete-type = पुष्टि करने के लिए { $name } टाइप करें
vm-snap-stop-to-roll-back = स्नैपशॉट पर वापस रोल करने के लिए VM को बंद करें।
vm-lib-download-from = पते से डाउनलोड करें...
vm-lib-details = विवरण
vm-lib-in-use = { $vms } द्वारा प्रयुक्त; इसे हटाने के लिए पहले इसे वहां से हटाएं
vm-lib-retry = फिर कोशिश करें
vm-lib-retry-failed = { $name } दोबारा डाउनलोड नहीं किया जा सका
vm-lib-failed-unknown = डाउनलोड बिना किसी कारण के रुक गया.
devices-sys-screen-title = वीएम को सर्वर का अपना ग्राफ़िक्स दें?
devices-sys-screen-warning = पुनरारंभ के बाद सर्वर की स्क्रीन काली रहेगी। इसे इस डैशबोर्ड से ही प्रबंधित करें.
devices-sys-screen-confirm = इसे वैसे भी बांधो

## Review fixes
vm-pci-console-confirm = इस वीएम के चलने के दौरान सर्वर की अपनी स्क्रीन डार्क रहती है
vm-pci-console-confirm-hint = आपके द्वारा चुना गया उपकरण सर्वर की स्क्रीन दिखाता है। VM चलने के दौरान इस डैशबोर्ड से सर्वर को प्रबंधित करें।
vms-foreign-title = { $count ->
    [one]कहीं और से { $pool } पर एक वीएम
   *[other]{ $count } VMs { $pool } पर अन्यत्र से
}
vms-foreign-hint = { $vms }. जब तक आप उन्हें आयात नहीं करते, तब तक उनका उपयोग नहीं किया जाता: { $reason }
vms-foreign-import = आयात करना…
vms-foreign-import-title = { $pool } पर VMs आयात करें?
vms-foreign-imported = वीएम आयात किए गए
step-importing-vms = आयात किया जा रहा है...

smart-intro = स्मार्ट पूल आपको प्रत्येक फ़ोल्डर के लिए सुरक्षा चुनने देते हैं। क्लासिक पूल एक लेआउट का उपयोग करते हैं।
smart-safe = सुरक्षित
smart-superSafe = अति सुरक्षित
smart-fast = तेज़
smart-safe-help = अलग-अलग डिस्क पर दो प्रतियां रखता है। दोनों प्रतियों के स्वस्थ होने पर, फ़ाइलें एक डिस्क के विफल होने से बच सकती हैं।
smart-superSafe-help = विभिन्न डिस्क पर तीन प्रतियाँ रखता है। सभी प्रतियों के स्वस्थ होने पर, फ़ाइलें दो डिस्क के विफल होने से बच सकती हैं।
smart-fast-help = सुरक्षा नहीं। एक विफल डिस्क आपको प्रत्येक फास्ट फ़ोल्डर से वंचित कर सकती है।
