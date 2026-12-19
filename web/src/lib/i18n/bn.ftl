# enzimOS Server web UI, English.

app-name = enzimOS সার্ভার

## Sign-in and setup

setup-title = এই সার্ভার সেট আপ করুন
setup-intro = অ্যাডমিনিস্ট্রেটর অ্যাকাউন্ট তৈরি করুন। সেটআপ কোড সার্ভারের সাথে সংযুক্ত একটি মনিটরে দেখানো হয়।
setup-code = সেটআপ কোড
setup-name = ব্যবহারকারীর নাম
setup-name-hint = ছোট হাতের অক্ষর, অঙ্ক, - এবং _
setup-password = পাসওয়ার্ড
setup-password-hint = কমপক্ষে 12টি অক্ষর
setup-password-confirm = পাসওয়ার্ড পুনরাবৃত্তি করুন
setup-submit = প্রশাসক তৈরি করুন
setup-passwords-differ = পাসওয়ার্ডগুলো আলাদা।
login-title = { $server } এ সাইন ইন করুন
login-name = ব্যবহারকারীর নাম
login-password = পাসওয়ার্ড
login-submit = সাইন ইন করুন
login-code-title = আপনার প্রমাণীকরণ কোড লিখুন
login-code-intro = আপনার প্রমাণীকরণকারী অ্যাপ খুলুন এবং { $server } এর জন্য কোড লিখুন।
login-code = ছয়-সংখ্যার কোড বা একটি পুনরুদ্ধার কোড
login-code-submit = চালিয়ে যান
login-back = পিছনে
sign-out = সাইন আউট করুন

## Errors, by API error code

error-wrong-credentials = ভুল নাম বা পাসওয়ার্ড।
error-wrong-code = ভুল কোড।
error-too-many-attempts = অনেক প্রচেষ্টা. { $seconds } সেকেন্ডের মধ্যে আবার চেষ্টা করুন।
error-sign-in-expired = যে খুব বেশী সময় নিয়েছে. আবার সাইন ইন করুন.
error-password-too-short = কমপক্ষে 12টি অক্ষর ব্যবহার করুন।
error-invalid-name = একটি অক্ষর দিয়ে শুরু করে ছোট হাতের অক্ষর, অঙ্ক, - এবং _ ব্যবহার করুন।
error-forbidden = সেই কোডটি সার্ভারের স্ক্রিনে নয়।
error-already-set-up = এই সার্ভারে ইতিমধ্যেই একজন প্রশাসক রয়েছে৷ পরিবর্তে সাইন ইন করুন.
error-unreachable = সার্ভার উত্তর দিচ্ছে না।
error-generic = কিছু ভুল হয়েছে ({ $code })।

## Navigation

nav-overview = সংক্ষিপ্ত বিবরণ
nav-notifications = বিজ্ঞপ্তি
nav-group-system = সিস্টেম

## Overview

overview-title = সংক্ষিপ্ত বিবরণ
overview-subtitle = { $server } · { $uptime } এর জন্য চলছে
stat-cpu = প্রসেসর
stat-cpu-detail = { $count ->
    [one]1 কোর
   *[other]{ $count } কোর
}· লোড { $load }
stat-memory = স্মৃতি
stat-memory-detail = { $total } এর { $used }
stat-network = নেটওয়ার্ক
stat-network-value = ↓ { $down }/s
stat-network-detail = ↑ { $up }/s পাঠানো হয়েছে
stat-uptime = জন্য দৌড়াচ্ছে
stat-storage = সংরক্ষণ
stat-storage-detail = { $size } এর মধ্যে { $used }{ $count ->
    [one]একটি পুল
   *[other]{ $count } পুল
}
stat-storage-none = এখনো কোনো পুল নেই
overview-apps = অ্যাপস
overview-apps-all = সব অ্যাপ
overview-app-open = খুলুন { $name }
overview-app-start = { $name } শুরু করুন
overview-app-stop = থামুন { $name }
overview-pools = পুল
overview-pools-all = পুল পরিচালনা করুন
overview-pool-free = { $free } বিনামূল্যে { $size }
overview-disks-all = সমস্ত ডিস্ক
overview-disks-summary = { $count ->
    [one]একটি ডিস্ক
   *[other]{ $count } ডিস্ক
}, { $healthy } সুস্থ
overview-disks-fine = কোন ডিস্ক মনোযোগ প্রয়োজন
disks-title = ডিস্ক
disks-description = এই সার্ভারের প্রতিটি ডিস্ক এবং এটি সম্পর্কে SMART কি রিপোর্ট করে।
disks-empty = কোনো ডিস্ক পাওয়া যায়নি।
disks-unavailable = ডিস্ক বিশদ এই মুহূর্তে উপলব্ধ নেই.
disk-subtitle = { $device } · { $size } { $transport } { $kind }{ $temperature ->
    [none] {""}
   *[other]{" "}· { $temperature } °সে
}
disk-kind-hdd = হার্ড ডিস্ক
disk-kind-ssd = SSD
health-good = সুস্থ
health-attention = মনোযোগ প্রয়োজন
health-failing = ব্যর্থ হচ্ছে
health-unknown = কোন স্মার্ট ডেটা নেই
notifications-title = বিজ্ঞপ্তি
notifications-empty = নতুন কিছু না। ডিস্ক সতর্কতা এবং অন্যান্য ইভেন্ট এখানে প্রদর্শিত হয়.
notifications-mark-read = সব পড়া হিসেবে চিহ্নিত করুন
notification-unread = অপঠিত

## Durations

uptime-days = { $days ->
    [one]1 দিন
   *[other]{ $days } দিন
}, { $hours ->
    [one]1 ঘন্টা
   *[other]{ $hours } ঘন্টা
}
uptime-hours = { $hours ->
    [one]1 ঘন্টা
   *[other]{ $hours } ঘন্টা
}, { $minutes } মিনিট
uptime-minutes = { $minutes } মিনিট

## Common

cancel = বাতিল করুন
close = বন্ধ করুন
loading = লোড হচ্ছে…
name-hint = ছোট হাতের অক্ষর, অঙ্ক, - এবং _
name-invalid = একটি ছোট হাতের অক্ষর দিয়ে শুরু করুন; তারপর ছোট হাতের অক্ষর, অঙ্ক, - এবং _ ব্যবহার করুন।

## Storage and users navigation

nav-group-storage = সংরক্ষণ
nav-disks = ডিস্ক
pools-view = দেখান
pools-tab = পুল ({ $count })
disks-tab = ডিস্ক ({ $count })
nav-pools = পুল
nav-shares = শেয়ার
nav-snapshots = স্ন্যাপশট
nav-import = আমদানি করুন
nav-files = ফাইল
nav-users = ব্যবহারকারীদের
storage-unavailable = স্টোরেজ তথ্য অনুপলব্ধ

## Reviewing a change

change-review = পর্যালোচনা
change-back = পিছনে
change-planning = ডিস্কগুলি পরীক্ষা করা হচ্ছে...
change-running = কাজ করছে...
change-review-again = আবার পর্যালোচনা করুন
change-failed-unchanged = কিছুই পরিবর্তন করা হয় নি. সার্ভার এখন কি খুঁজে পায় তা দেখতে এটি আবার পর্যালোচনা করুন।
change-failed-partial = পরিবর্তন শুরু হয়েছে এবং অসম্পূর্ণ হতে পারে। ডিস্ক চেক করুন, তারপর আবার পর্যালোচনা করুন।
change-failed-unknown = পরিবর্তন শেষ হয়নি। ফলাফল পরীক্ষা করুন, তারপর আবার পর্যালোচনা করুন।
step-checking-disks = আপনি যে ডিস্কগুলি পর্যালোচনা করেছেন তা পরীক্ষা করা হচ্ছে...
step-creating = তৈরি করা হচ্ছে...
step-importing = শুধুমাত্র পড়ার জন্য আমদানি করা হচ্ছে...
step-mounting = শুধুমাত্র পড়ার জন্য মাউন্ট করা হচ্ছে...
step-merging = ফোল্ডারগুলি মার্জ করা হচ্ছে...
step-sharing = শেয়ার করা হচ্ছে...
step-unsharing = শেয়ার বন্ধ করা হচ্ছে...
step-unmounting = আনমাউন্ট করা হচ্ছে...
step-configuring = কনফিগার করা হচ্ছে...
step-erasing = প্যারিটি ডিস্ক মুছে ফেলা হচ্ছে...
step-formatting = বিন্যাস হচ্ছে...
step-syncing = কম্পিউটিং সমতা; এটি বড় ডিস্কে ঘন্টা সময় নিতে পারে...
step-replacing = প্রতিস্থাপন করা হচ্ছে...
step-resilvering = নতুন ডিস্কে ডেটা অনুলিপি করা; এটি কয়েক ঘন্টা সময় নিতে পারে…
step-balancing = সবকিছু আবার মিরর করা হচ্ছে...
step-replace-format = নতুন ডিস্ক ফরম্যাট করা হচ্ছে...
step-replace-rebuild = সমতা থেকে ফাইল পুনর্নির্মাণ; এটি কয়েক ঘন্টা সময় নিতে পারে…
step-replace-check = পুনর্নির্মিত ফাইলগুলি পরীক্ষা করা হচ্ছে...
step-replace-sync = সমতা আপডেট করা হচ্ছে...
plan-erases = এই ডিস্কের সবকিছু মুছে ফেলা হবে। আপনি যে ডিস্কগুলি ব্যবহার করতে চান তার সাথে সিরিয়াল নম্বরগুলি মেলে কিনা তা পরীক্ষা করুন৷
plan-erases-parity = { $serial }-এ পুরানো Unraid প্যারিটি মুছে ফেলা হয়েছে৷ ডেটা ডিস্কের ফাইলগুলি স্পর্শ করা হয় না। আপনি যে ডিস্কটি ব্যবহার করতে চান তার সাথে সিরিয়াল নম্বরটি মেলে কিনা তা পরীক্ষা করুন৷
plan-erases-replace = { $serial } এর সবকিছু মুছে ফেলা হয়েছে৷ এটি যে ডিস্কটি প্রতিস্থাপন করে তা লেখা হয় না।
plan-erases-disk = মুছে ফেলার ফলে { $disk } এ পার্টিশন টেবিল এবং ফাইল সিস্টেম স্বাক্ষর মুছে যায় যাতে ডিস্কটি পুনরায় ব্যবহার করা যায়। এর ফাইলগুলি আর খোলা যাবে না, এবং এটি পূর্বাবস্থায় ফেরানো যাবে না; ডেটা নিজেই এখনও পুনরুদ্ধারযোগ্য হতে পারে। চেক করুন যে { $disk } হল সেই ডিস্ক যা আপনি মুছতে চান৷
plan-from-parity = প্যারিটি সর্বশেষ আপডেট করা হয়েছিল { $when }৷ তারপর থেকে { $serial } এ ফাইলে করা পরিবর্তনগুলি হারিয়ে গেছে৷
plan-replaces = প্রতিস্থাপন করে
plan-replacement = নতুন ডিস্ক
plan-old-missing = missing
plan-old-missing-disk = অনুপস্থিত ডিস্ক
plan-from-parity-never = প্যারিটি এখনও আপ টু ডেট করা হয়নি, তাই ফাইলগুলি সব পুনঃনির্মাণ করা যাবে না।
plan-from-parity-failed = শেষ প্যারিটি আপডেট ব্যর্থ হয়েছে, তাই সাম্প্রতিক পরিবর্তনগুলিও হারিয়ে যেতে পারে৷
plan-replace-encrypted = নতুন ডিস্কটিও এনক্রিপ্ট করা হয়েছে। অ্যারে এখনও একই Unraid পাসফ্রেজ দিয়ে আনলক করে।
plan-name = নাম
plan-layout = লেআউট
plan-layout-value = { $layout } ({ $kind })
plan-step-zfs-import = শুধুমাত্র পড়ার জন্য পুল আমদানি করুন
plan-step-zfs-mount = শুধুমাত্র পঠনযোগ্য ফাইল সিস্টেম খুলুন; এনক্রিপ্ট করা লক থাকে
plan-step-share-folders = প্রতিটি টপ-লেভেল ফোল্ডার শুধুমাত্র পড়ার জন্য শেয়ার করুন
plan-step-unraid-mount = শুধুমাত্র পঠনযোগ্য প্রতিটি ডেটা ডিস্ক খুলুন
plan-step-unraid-merge = একটি দৃশ্যে ডিস্ক জুড়ে প্রতিটি ফোল্ডার একত্রিত করুন
plan-step-lvm-activate = ভলিউম গ্রুপ খুলুন এবং প্রতিটি ভলিউম শুধুমাত্র পঠনযোগ্য করুন
plan-step-lvm-mount = প্রতিটি ভলিউমের ফাইল সিস্টেম শুধুমাত্র পঠনযোগ্য খুলুন; শুধুমাত্র-পঠনযোগ্য লুপ ডিভাইসের মাধ্যমে VM ডিস্ক
plan-step-parity-untouched = প্যারিটি ডিস্কগুলিকে স্পর্শ না করে ছেড়ে দিন
plan-step-unshare = এর ফোল্ডার শেয়ার করা বন্ধ করুন
plan-step-unmount = ডিস্ক বন্ধ করুন; তাদের কিছুই পরিবর্তন হয় না
plan-step-array-mount = প্রতিটি শুরুতে প্রতিটি ডেটা ডিস্ক রিড-রাইট খুলুন
plan-step-array-merge = একটি পুল মধ্যে ডিস্ক একত্রিত; নতুন ফাইলগুলি সবচেয়ে ফাঁকা স্থান সহ ডিস্কে যায়
plan-step-array-shares = প্রতিটি শীর্ষ-স্তরের ফোল্ডার ভাগ করুন
plan-step-parity-erase = পুরানো প্যারিটি ডিস্ক মুছুন
plan-step-parity-format = SnapRAID সমতার জন্য এটি ফরম্যাট করুন
plan-step-parity-config = এটি দিয়ে প্রতিটি ডেটা ডিস্ক সুরক্ষিত করুন
plan-step-parity-sync = এখন সমতা গণনা করুন, তারপর আবার প্রতি রাতে
plan-step-replace-zfs = পুরনো ডিস্কের জায়গায় নতুন ডিস্ক যোগ করুন
plan-step-replace-resilver = অন্যান্য ডিস্ক থেকে এটিতে ডেটা অনুলিপি করুন। এটি শেষ না হওয়া পর্যন্ত পুলের দ্বিতীয় কপি নেই, তাই অন্যান্য ডিস্কগুলি সংযুক্ত রাখুন
plan-step-replace-btrfs = অন্য একটি থেকে নতুন ডিস্কে ডেটা অনুলিপি করুন
plan-step-replace-balance = সবকিছু আবার মিরর করা হয় তা নিশ্চিত করুন
plan-step-replace-format = পুরনো ডিস্কের জায়গায় নতুন ডিস্ক ফরম্যাট করুন
plan-step-replace-rebuild = সমতা থেকে এর ফাইলগুলি পুনর্নির্মাণ করুন
plan-step-replace-check = সমতার বিরুদ্ধে পুনর্নির্মিত ফাইলগুলি পরীক্ষা করুন
plan-step-replace-sync = সমতা আপডেট করুন
plan-adopts = এই ডিস্কগুলিতে লেখার ফলে Unraid এর প্যারিটি পুরানো হয়ে যায়। আপনি এখানে সেট আপ না করা পর্যন্ত অ্যারের কোন সমতা নেই। ডিস্কগুলি পরে Unraid-এ ফিরে যেতে পারে, কিন্তু Unraid-কে তার সমতা পুনর্নির্মাণ করতে হবে।
plan-writes-nothing = এই ডিস্কগুলিতে কিছুই লেখা নেই। যেকোন সময় যে সিস্টেম থেকে তারা এসেছে সেখানে আপনি তাদের ফিরিয়ে দিতে পারেন।
plan-keeps-files = ফাইল যেখানে আছে সেখানেই থাকে; শুধুমাত্র ভাগ যায়.
plan-capacity = ব্যবহারযোগ্য স্থান
plan-path = অবস্থান
plan-disks = { $count ->
    [one]1টি ডিস্ক
   *[other]{ $count } ডিস্ক
}
plan-untouched = { $count ->
    [one]অস্পৃশ্য বাম
   *[other]বাম অস্পর্শ ({ $count })
}
plan-commands = কমান্ড

## Disks

disks-page-title = ডিস্ক
disks-page-description = সার্ভারের প্রতিটি ডিস্ক এবং এতে কী রয়েছে। পুরানো ডেটা সহ একটি ডিস্ক শুধুমাত্র তখনই লেখা হয় যখন আপনি এটি মুছবেন।
disks-unused-title = একটি পুল জন্য প্রস্তুত
disks-unused-description = খালি ডিস্ক, একটি নতুন পুলের জন্য প্রস্তুত।
disks-in-use-title = ব্যবহারে
disks-foreign-title = পুরানো ডেটা সহ অব্যবহৃত
disks-foreign-description = শুধুমাত্র পঠনযোগ্য ফাইলগুলি খুলতে একটি পুল বা ডিস্ক আমদানি করুন, বা একটি পুলে এটি ব্যবহার করার জন্য একটি ডিস্ক মুছুন৷ আপনি এটি মুছে ফেলা ছাড়া এখানে কিছুই লেখা নেই.
disk-identity-shared = এর পরিচয় অনন্য নয় (একটি দ্বিতীয় নামস্থান বা পথ), তাই এটি মুছে ফেলা বা পুলে ব্যবহার করা যাবে না
disk-line = { $device } · { $size } · { $transport }
disk-unnamed = নামহীন ডিস্ক
disk-erase = ডিস্ক মুছে ফেলুন...
disk-erase-why = এই ডিস্ক মুছে ফেলুন
disk-erase-hint = এটি এখনও পুরানো তথ্য ধারণ করে। মুছে ফেলার ফলে পার্টিশন টেবিল এবং ফাইল সিস্টেম স্বাক্ষর মুছে যায় যাতে ডিস্কটি পুনরায় ব্যবহার করা যায়।
disk-erase-title = মুছে ফেলবেন { $disk }?
disk-erase-confirm = ডিস্ক মুছুন
disk-erase-done = { $disk } মুছে ফেলা হয়েছে
role-empty = অব্যবহৃত
role-system = সিস্টেম
role-pool = পুল { $pool }
role-zfs = ZFS পুল { $pool }
role-unraid-data = আনরাইড ডেটা · { $filesystem }
role-unraid-data-encrypted = Unraid ডেটা · এনক্রিপ্ট করা { $filesystem }
role-unraid-data-locked = Unraid ডেটা · এনক্রিপ্ট করা
role-unraid-parity = আনরাইড সমতা
role-unraid-flash = Unraid ফ্ল্যাশ
role-proxmox = প্রক্সমক্স এলভিএম
role-plain = { $filesystem }
role-plain-labelled = { $filesystem } “{ $label }”
role-unknown = অজানা
role-in-use = ব্যবহারে
role-note-zfs-host = { $host } দ্বারা শেষবার ব্যবহার করা হয়েছে

## Pools

pools-title = পুল
pools-description = ক্লাসিক পুলগুলি একটি লেআউট ব্যবহার করে ডিস্কগুলিকে একত্রিত করে। আপনার ফাইলগুলির একটি পৃথক ব্যাকআপ রাখুন।
pools-new = নতুন পুল
pools-none = এখনো কোনো পুল নেই
pools-none-hint = { $count ->
    [one]1টি অব্যবহৃত ডিস্ক একটি পুলের জন্য প্রস্তুত।
   *[other]{ $count } অব্যবহৃত ডিস্ক একটি পুলের জন্য প্রস্তুত।
}
pools-none-no-disks = একটি খালি ডিস্ক যোগ করুন, বা একটি পুল তৈরি করতে ডিস্কের অধীনে পুরানো ডেটা সহ একটি মুছুন৷
pool-summary = { $kind } · { $layout } ·{ $disks ->
    [one]1টি ডিস্ক
   *[other]{ $disks } ডিস্ক
}
pool-usage = { $size } এর { $used } ব্যবহার করা হয়েছে
pool-name = নাম
pool-filesystem = ফাইল সিস্টেম
pool-layout = লেআউট
pool-disks = { $count ->
    [one]ডিস্ক
   *[other]ডিস্ক (অন্তত { $count })
}
pool-create-confirm = { $count ->
    [one]1 ডিস্ক মুছে ফেলুন এবং তৈরি করুন
   *[other]{ $count } ডিস্ক মুছুন এবং তৈরি করুন
}
pool-created = পুল { $name } তৈরি করা হয়েছে৷
pool-review-title = { $count ->
    [one]1 ডিস্ক মুছে ফেলুন এবং "{ $name }" তৈরি করবেন?
   *[other]{ $count } ডিস্ক মুছে ফেলবেন এবং "{ $name }" তৈরি করবেন?
}
kind-zfs = ZFS
kind-btrfs = btrfs
kind-array = গৃহীত অ্যারে
layout-independent = সমতা নেই
layout-snapraid = SnapRAID সমতা
array-no-parity = সমতা নেই
array-no-parity-hint = একটি ডিস্ক ব্যর্থ হলে, এটির ফাইলগুলি হারিয়ে যায়। পুরানো প্যারিটি ডিস্ক ব্যবহার করা হয় না।
array-unprotected = অরক্ষিত
array-parity-setup = সমতা সেট আপ করুন...
array-parity-snapraid = SnapRAID সমতা দ্বারা সুরক্ষিত
array-parity-synced = প্যারিটি সর্বশেষ আপডেট হয়েছে { $when }
array-parity-not-synced = সমতা এখনও গণনা করা হয়নি
array-parity-title = { $name } এর জন্য সমতা সেট আপ করুন
array-parity-intro = SnapRAID পুরানো প্যারিটি ডিস্কে প্যারিটি রাখে এবং প্রতি রাতে এটি আপডেট করে। যদি একটি ডিস্ক ব্যর্থ হয়, এটি ফাইলগুলিকে শেষ আপডেটের মতো পুনর্নির্মাণ করতে পারে; তারপর থেকে পরিবর্তনগুলি সুরক্ষিত নয়। সেই ডিস্কের Unraid এর সমতা মুছে ফেলা হয়েছে।
array-parity-review = প্যারিটি ডিস্ক মুছে ফেলবেন এবং SnapRAID সেট আপ করবেন?
array-parity-confirm = মুছে ফেলুন এবং সমতা সেট আপ করুন
array-parity-done = { $name } SnapRAID সমতা দ্বারা সুরক্ষিত
pool-locked = এনক্রিপ্ট করা ডিস্ক লক করা হয়
pool-locked-hint = প্রতিটি রিস্টার্টে ডিস্ক লক হয়। যতক্ষণ না আপনি সেগুলি আনলক করছেন, ফাইল, শেয়ার এবং { $name } এ নির্ধারিত চেকগুলি অনুপলব্ধ৷
pool-unlock = আনলক...
pool-unlock-title = আনলক করুন { $name }
pool-unlock-body = Unraid-এ অ্যারে শুরু করতে আপনি যে পাসফ্রেজটি ব্যবহার করেন তা লিখুন। এটা সংরক্ষণ করা হয় না.
pool-unlock-confirm = আনলক করুন
pool-disk-missing-title = অনুপস্থিত ডিস্ক · { $serial }
pool-disk-missing = অনুপস্থিত: সংযুক্ত বা সনাক্ত করা হয়নি.
pool-disk-risk = এটি প্রতিস্থাপিত না হওয়া পর্যন্ত { $name } এর কোনো দ্বিতীয় কপি নেই।
pool-disk-risk-array = { $name } এর ফাইলগুলি প্রতিস্থাপিত না হওয়া পর্যন্ত অনুপলব্ধ; এর ফাইলগুলি সমতা থেকে পুনর্নির্মাণ করা হয়।
pool-size-locked = আনলক করার পরে সাইজ দেখানো হয়েছে
pool-checks = চেক করে
import-adopt-incomplete-title = অ্যারের সমস্ত ডিস্ক এখানে নেই
pool-replace = প্রতিস্থাপন...
pool-replace-title = { $name } এ একটি ডিস্ক প্রতিস্থাপন করুন
pool-replace-intro = { $old } প্রতিস্থাপিত হবে। পুলটি অন্যান্য ডিস্ক থেকে নতুন ডিস্কে তার ডেটা কপি করে।
pool-replace-intro-array = { $old } প্রতিস্থাপিত হবে। এর ফাইলগুলি সমতা থেকে নতুন ডিস্কে পুনর্নির্মাণ করা হয়।
pool-replace-with = দিয়ে প্রতিস্থাপন করুন
pool-replace-no-disk = একটি খালি ডিস্ককে অন্তত যতটা বড় ডিস্কটি প্রতিস্থাপন করে তার সাথে সংযুক্ত করুন।
pool-replace-review = নতুন ডিস্ক মুছে ফেলবেন এবং প্রতিস্থাপন করবেন?
pool-replace-confirm = মুছে ফেলুন এবং প্রতিস্থাপন করুন
pool-replaced = { $name } এর ডিস্ক প্রতিস্থাপিত হয়েছে
pool-degraded-unprotected = একটি ডিস্ক অনুপস্থিত
pool-degraded-unprotected-hint = এই পুলটি কোনও অনুলিপি বা সমতা রাখে না, তাই ডিস্কটি পুনর্নির্মাণ করা যাবে না। এটির ফাইলগুলিতে পৌঁছানোর জন্য এটি পুনরায় সংযোগ করুন৷
check-scrub = স্ক্রাব
check-sync = সমতা আপডেট
check-schedule = { $check } সময়সূচী
check-schedule-daily = দৈনিক
check-schedule-weekly = সাপ্তাহিক
check-schedule-monthly = মাসিক
check-schedule-off = বন্ধ
check-schedule-saved = সময়সূচী সংরক্ষিত
check-now = এখন পরীক্ষা করুন
check-started = শুরু হয়েছে। এটি ব্যাকগ্রাউন্ডে চলতে থাকে।
check-running = চলছে...
check-never = এখনো দৌড়েনি
check-next = পরবর্তী { $when }
check-due-now = এখন বকেয়া
check-due-days = in { $days ->
    [one]1 দিন
   *[other]{ $days } দিন
}
check-last-ok = শেষ রান { $when }: কোনো সমস্যা নেই
check-last-repaired = শেষ রান { $when }: ক্ষতিগ্রস্ত ডেটা মেরামত করা হয়েছে
check-last-failed = শেষ রান { $when }: ব্যর্থ হয়েছে
check-failed = ব্যর্থ
check-repaired = মেরামত করা হয়েছে
layout-single = একক ডিস্ক
layout-mirror = আয়না
layout-raidz1 = RAIDZ1
layout-raidz2 = RAIDZ2
layout-single-hint = কোন অপ্রয়োজনীয়তা: ডিস্ক ব্যর্থ হলে, এর ফাইলগুলি হারিয়ে যায়।
layout-mirror-hint = প্রতিটি ডিস্ক একটি সম্পূর্ণ কপি ধারণ করে। একটি ডিস্ক ব্যর্থ ছাড়া বাকি সব.
layout-raidz1-hint = সমতা একটি ডিস্ক এর মূল্য. একটি ডিস্ক ব্যর্থ থেকে বেঁচে যায়।
layout-raidz2-hint = দুটি ডিস্কের সমতা মূল্য। দুটি ডিস্ক ব্যর্থ থেকে বেঁচে যায়।
health-pool-online = সুস্থ
health-pool-degraded = অধঃপতন
health-pool-faulted = দোষযুক্ত
health-pool-unavailable = অনুপলব্ধ
health-pool-locked = তালাবদ্ধ
dataset-new = নতুন ডেটাসেট
dataset-new-in = { $pool } এ নতুন ডেটাসেট
dataset-name = নাম
dataset-hint = একটি ডেটাসেট হল একটি ফোল্ডার যার নিজস্ব স্ন্যাপশট রয়েছে, যেমন মিডিয়া বা ফটো।
dataset-create-confirm = তৈরি করুন
dataset-created = ডেটাসেট { $name } তৈরি করা হয়েছে

## Shares

shares-title = শেয়ার
shares-description = ফোল্ডারগুলি লোকেরা তাদের কম্পিউটার থেকে \\{ $server } এ খোলে৷ লোকেরা তাদের সার্ভার অ্যাকাউন্ট দিয়ে সাইন ইন করে, যদি না শেয়ার কারো জন্য খোলা থাকে। NFS চিহ্নিত শেয়ারগুলি আপনার তালিকাভুক্ত কম্পিউটারগুলি থেকেও খোলা যেতে পারে৷
shares-new = নতুন শেয়ার
shares-none = এখনও কিছুই ভাগ করা হয় না
shares-none-hint = একটি ডেটাসেট শেয়ার করুন যাতে লোকেরা তাদের কম্পিউটার থেকে এটি খুলতে পারে।
shares-none-no-datasets = প্রথমে একটি পুল এবং একটি ডেটাসেট তৈরি করুন।
share-name = নাম
share-name-hint = নেটওয়ার্কে লোকেরা যে নামটি দেখে।
share-dataset = ডেটাসেট
share-access = কে খুলতে পারে
share-access-for = { $user } এর জন্য অ্যাক্সেস
access-none = প্রবেশাধিকার নেই
access-read = পড়ুন
access-write = পড়ুন এবং লিখুন
share-nobody = এখনো কেউ নেই
share-anyone = নেটওয়ার্কে যে কেউ
share-anyone-badge = যে কেউ
share-anyone-summary-read = যে কেউ দেখতে পারেন
share-anyone-summary-write = যে কেউ সম্পাদনা করতে পারেন
share-anyone-warning-read = আপনার নেটওয়ার্কের যে কেউ পাসওয়ার্ড ছাড়াই এই ফাইলগুলি খুলতে এবং অনুলিপি করতে পারে৷ কিছু Windows PC পাসওয়ার্ড-মুক্ত শেয়ার প্রত্যাখ্যান করে; একটি শেয়ার পাসওয়ার্ড এখনও সেখানে কাজ করে।
share-anyone-warning-write = আপনার নেটওয়ার্কে থাকা যে কেউ একজন ভিজিটর ফোন সহ পাসওয়ার্ড ছাড়াই এই ফাইলগুলি পরিবর্তন বা মুছে ফেলতে পারে৷ স্ন্যাপশট আপনাকে ফাইল ফেরত পেতে দেয়।
plan-guest-read = আপনার নেটওয়ার্কে থাকা যে কেউ পাসওয়ার্ড ছাড়াই এই শেয়ারটি পড়তে পারে৷
plan-guest-write = আপনার নেটওয়ার্কের যে কেউ পাসওয়ার্ড ছাড়াই এই শেয়ারের ফাইলগুলি পরিবর্তন এবং মুছে ফেলতে পারে৷
share-access-summary-read = { $user } দেখতে পারে
share-access-summary-write = { $user } সম্পাদনা করতে পারে
share-read-only = শুধু পড়ার জন্য
share-edit = শেয়ার করুন { $name }
share-save = সংরক্ষণ করুন
share-saved = শেয়ার { $name } সংরক্ষিত
share-remove = শেয়ার করা বন্ধ করুন
share-remove-title = শেয়ার করা বন্ধ করবেন { $name }?
share-removed = { $name } আর ভাগ করা নেই৷
share-tm = টাইম মেশিন ব্যাকআপের জন্য ব্যবহার করুন
share-tm-badge = টাইম মেশিন
share-tm-no-writer = অন্তত একজনকে পড়তে এবং লিখতে দিন যাতে তারা ব্যাক আপ করতে পারে৷
share-tm-hint = আপনার নেটওয়ার্কের ম্যাকগুলি টাইম মেশিন সেটিংসে এই ভাগটি খুঁজে পায়৷ যারা এই শেয়ারটি সম্পাদনা করতে পারে তারা এটিতে ব্যাক আপ করতে পারে এবং একে অপরের ব্যাকআপ দেখতে পারে, তাই প্রতিটি Mac এ এনক্রিপ্ট ব্যাকআপ চালু করুন৷
share-tm-limit = সমস্ত ব্যাকআপের জন্য স্থান (GB)
share-tm-limit-hint = পুরো ভাগ ব্যবহার করার জন্য খালি ছেড়ে দিন। টাইম মেশিন পূর্ণ হয়ে গেলে পুরানো ব্যাকআপ সরিয়ে দেয়।
share-tm-limit-invalid = কমপক্ষে 10 এর একটি সম্পূর্ণ সংখ্যা ব্যবহার করুন বা এটি খালি রাখুন
share-nfs = এছাড়াও NFS এর বেশি শেয়ার করুন
share-nfs-badge = NFS
share-nfs-summary = NFS: { $clients }
share-nfs-clients = কম্পিউটার যা এটি মাউন্ট করতে পারে
share-nfs-clients-hint = শূন্যস্থান দ্বারা পৃথক করা এক বা একাধিক ঠিকানা। 192.168.1.0/24 মানে 192.168.1.1 থেকে 192.168.1.254 পর্যন্ত প্রতিটি ডিভাইস।
share-nfs-clients-invalid = ঠিকানা বা নেটওয়ার্ক ব্যবহার করুন যেমন 192.168.1.20 বা 192.168.1.0/24। ইন্টারনেটে প্রতিটি ঠিকানার সাথে শেয়ার করা অনুমোদিত নয়।
share-nfs-read-only = NFS এর উপরে শুধুমাত্র পঠনযোগ্য
share-nfs-warning = NFS এর কোনো পাসওয়ার্ড নেই এবং উপরে তালিকাভুক্ত ব্যক্তিদের উপেক্ষা করে। আপনার Wi-Fi-এর অতিথি সহ এই ঠিকানাগুলির প্রতিটি ডিভাইস শেয়ার খুলতে পারে এবং NFS-এর উপরে শুধুমাত্র পঠনযোগ্য না থাকলে ফাইলগুলি পরিবর্তন করতে পারে৷ NFS এর উপরে লেখা ফাইলগুলি শেয়ার গোষ্ঠীর অন্তর্গত, কোনো ব্যক্তির নয়।
share-nfs-mount = একটি Linux কম্পিউটারে, এটির সাথে মাউন্ট করুন:
## Snapshots

snapshots-title = স্ন্যাপশট
snapshots-description = স্ন্যাপশটগুলি একটি ডেটাসেটের আগের সংস্করণগুলি রাখে, তাই মুছে ফেলা বা পরিবর্তিত ফাইলগুলিকে ফিরিয়ে আনা যেতে পারে।
snapshots-dataset = ডেটাসেট
snapshots-no-datasets = এটির স্ন্যাপশট নিতে একটি ডেটাসেট তৈরি করুন।
snapshots-schedule = সময়সূচী
snapshots-schedule-hint = সার্ভারের স্থানীয় সময় এবং দিনগুলিতে স্বয়ংক্রিয়ভাবে নেওয়া হয়; সবচেয়ে পুরানো অপসারণ করা হয় যখন আপনি রাখা বেশী আছে.
snapshots-schedule-for = { $dataset } এর স্ন্যাপশট
snapshots-change = পরিবর্তন
snapshots-off = কোনো স্বয়ংক্রিয় স্ন্যাপশট নেই
snapshots-keep-hint = একেকটা কতগুলো রাখতে হবে। 0 এই ধরনের বন্ধ করে এবং এর স্বয়ংক্রিয় স্ন্যাপশটগুলি সরিয়ে দেয়।
snapshots-save = সংরক্ষণ করুন
snapshots-saved = সময়সূচী সংরক্ষিত
snapshots-list = { $count ->
    [one]1 স্ন্যাপশট
   *[other]{ $count } স্ন্যাপশট
}
snapshots-none = এখনও কোন স্ন্যাপশট
snapshots-latest = সাম্প্রতিক { $count } দেখাচ্ছে
snapshots-unavailable = স্ন্যাপশট অনুপলব্ধ
keep-hourly = { $count } ঘন্টায়
keep-daily = { $count } দৈনিক
keep-weekly = { $count } সাপ্তাহিক
keep-monthly = { $count } মাসিক
kind-label-hourly = ঘণ্টায়
kind-label-daily = দৈনিক
kind-label-weekly = সাপ্তাহিক
kind-label-monthly = মাসিক
snapshot-manual = ম্যানুয়াল
snapshot-take = স্ন্যাপশট নিন
snapshot-take-confirm = স্ন্যাপশট নিন
snapshot-name = নাম
snapshot-name-hint = যেমন আগে-পরিষ্কার। ম্যানুয়াল স্ন্যাপশটগুলি কখনই স্বয়ংক্রিয়ভাবে সরানো হয় না।
snapshot-taken = স্ন্যাপশট { $name } নেওয়া হয়েছে৷

## Import

import-title = ডিস্ক আমদানি করুন
import-description = Unraid, TrueNAS বা Proxmox থেকে ডিস্ক। শুধুমাত্র-পঠন আমদানি করা তাদের উপর কিছুই পরিবর্তন করে না, তাই আপনি যেকোনও সময় সেগুলিকে পুরানো সিস্টেমে ফিরিয়ে দিতে পারেন। একটি Unraid অ্যারেও গ্রহণ করা যেতে পারে, তাই আপনি এখানে এটি লিখতে পারেন।
import-none = আমদানি করার মতো কিছুই নেই
import-none-hint = অন্য সিস্টেমের ডিস্কগুলি সংযুক্ত করুন এবং সেগুলি এখানে উপস্থিত হবে।
import-unraid-found = আনরাইড অ্যারে { $name }
import-lvm-found = প্রক্সমক্স স্টোরেজ { $name } (LVM)
import-zfs-found = ZFS পুল { $name }
import-counts = { $data ->
    [one]1 ডাটা ডিস্ক
   *[other]{ $data } ডেটা ডিস্ক
}{ $missing ->
    [0] {""}
   *[other]{" ("}_{ $missing } অনুপস্থিত{")"}
}{ $untouched ->
    [0] {""}
    [one]{" · 1 প্যারিটি ডিস্ক"}
   *[other]{" · "}_{ $untouched } প্যারিটি ডিস্ক
}{ $gone ->
    [0] {""}
    [one]{" · ১টি প্যারিটি ডিস্ক (সংযুক্ত নয়)"}
   *[other]{" · "}_{ $gone } প্যারিটি ডিস্ক (সংযুক্ত নয়)
}
import-untouched = অস্পৃশ্য বাম
import-read-only = শুধু পড়ার জন্য
import-shared-as = { $shares } হিসাবে শুধুমাত্র পঠনযোগ্য ভাগ করা হয়েছে
import-show = শুধুমাত্র পড়ার জন্য আমদানি করুন
import-show-title = আমদানি { $name } শুধুমাত্র-পঠন?
import-shown = { $name } আমদানি করা শুধুমাত্র-পঠন
import-release = আমদানি বন্ধ করুন
import-release-title = { $name } আমদানি করা বন্ধ করবেন?
import-released = { $name } আর আমদানি করা হয় না
import-note-last-used-by = { $value } দ্বারা শেষবার ব্যবহার করা হয়েছে
import-note-parity-untouched = শুধুমাত্র-পঠন আমদানি করা প্যারিটি ডিস্কটিকে অপরিবর্তিত রাখে, তাই অ্যারেটি Unraid-এর জন্য বৈধ থাকে।
import-note-flash-shares = ফ্ল্যাশ ড্রাইভ শেয়ার { $value } তালিকাভুক্ত করে।
import-note-incomplete = পুলের সমস্ত ডিস্ক সংযুক্ত নয়।
import-note-pool-state = ZFS পুলটিকে { $value } হিসাবে রিপোর্ট করে।
import-note-unsupported-features = পুল ZFS বৈশিষ্ট্য ব্যবহার করে এই সার্ভার এখনও সমর্থন করে না।
import-note-name-taken = এই সার্ভারে ইতিমধ্যেই { $value } নামে একটি পুল রয়েছে৷
import-note-zfs-status = { $value }
import-note-lvm-volumes = প্রতিটি ভলিউম তার নিজস্ব পঠনযোগ্য শেয়ার হয়ে যায়: রুট হল প্রক্সমক্স সিস্টেম নিজেই, এবং প্রতি ভিএম বা কন্টেইনার ডিস্কে একটি থাকে। vm-101-এর নম্বরটি হল প্রক্সমক্সে VM-এর ID; part2 এর দ্বিতীয় পার্টিশন।
import-note-system-pool = এটি TrueNAS এর নিজস্ব সিস্টেম ডিস্ক, আপনার ফাইল নয়। আপনার ফাইলগুলি অন্যান্য পুলে রয়েছে, তাই আপনাকে সাধারণত এটি আমদানি করতে হবে না৷
import-note-missing-disks = অ্যারে থেকে অনুপস্থিত: { $value }
import-adopt = পড়া-লেখা গ্রহণ করুন...
import-adopt-title = { $name } পড়া-লেখা গ্রহণ করুন
import-adopt-intro = শুধুমাত্র পঠনযোগ্য আমদানির বিপরীতে, এই সার্ভার অ্যারেতে লেখে: এর ডেটা ডিস্কগুলি একটি পুল হয়ে যায় এবং প্রতিটি শীর্ষ-স্তরের ফোল্ডার একটি ভাগ হয়ে যায়। ফাইল যেখানে আছে সেখানেই থাকে। আপনি এটি সেট আপ না করা পর্যন্ত কোন সমতা নেই.
import-adopt-unwell = { $disks }{ $count ->
    [one]ত্রুটি রিপোর্ট করা হয়.
   *[other]ত্রুটি রিপোর্ট করা হয়.
}সমতা ছাড়া, একটি ব্যর্থ ডিস্ক এতে থাকা ফাইলগুলি হারায়। এগুলিকে প্রথমে অন্য কোথাও অনুলিপি করুন বা গ্রহণ করার পরেই সমতা সেট করুন৷
import-adopt-review = অ্যারেটিকে { $name } হিসাবে গ্রহণ করবেন?
import-adopt-confirm = দত্তক
import-adopted = অ্যারেটি এখন পুল { $name }
import-missing = অনুপস্থিত
import-not-connected = সংযুক্ত নয়
import-dataset-locked = এনক্রিপ্ট করা · লক করা হয়েছে। আপনি এটি আনলক না করা পর্যন্ত এর ফাইলগুলি দেখানো হয় না৷
import-dataset-locked-children = এনক্রিপ্ট করা · লক করা হয়েছে। এর ফাইল এবং{ $children ->
    [one]ভিতরে ডেটাসেট
   *[other]ভিতরে { $children } ডেটাসেট
}আপনি এটি আনলক না করা পর্যন্ত দেখানো হয় না।
import-dataset-unlock = আনলক...
import-dataset-unlock-title = আনলক করুন { $name }
import-dataset-unlock-passphrase = এই ডেটাসেটের জন্য আপনি যে পাসফ্রেজ সেট করেছেন তা লিখুন। এর ফাইলগুলি শুধুমাত্র পঠনযোগ্য শেয়ারে পরিণত হয়; ডিস্কে কিছুই পরিবর্তন হয় না। পাসফ্রেজটি সংরক্ষণ করা হয় না, তাই সার্ভার পুনরায় চালু হওয়ার পরে আপনি এটি আবার লিখবেন।
import-dataset-unlock-key = এই ডেটাসেট একটি উৎপন্ন কী ব্যবহার করে। TrueNAS (ডেটাসেট › রপ্তানি কী) থেকে আপনি যে কী ফাইলটি রপ্তানি করেছেন তা চয়ন করুন বা কী পেস্ট করুন (64 অক্ষর, 0-9 এবং a–f)। এর ফাইলগুলি শুধুমাত্র পঠনযোগ্য শেয়ারে পরিণত হয়; ডিস্কে কিছুই পরিবর্তন হয় না। কীটি সংরক্ষণ করা হয় না, তাই সার্ভার পুনরায় চালু হওয়ার পরে আপনি এটি আবার লিখবেন।
unlock-key = চাবি
unlock-key-file = কী ফাইল নির্বাচন করুন...
unlock-key-file-wrong = এই ফাইলটিতে { $name } এর জন্য কোনো কী নেই।
unlock-key-file-unreadable = এই ফাইলটি একটি TrueNAS কী ফাইল নয়।
unlock-key-file-chosen = { $name } থেকে
unlock-key-hint = 64টি অক্ষর, 0-9 এবং a-f
unlock-dataset-passphrase-hint = কেস-সংবেদনশীল, কমপক্ষে 8টি অক্ষর
import-system-badge = TrueNAS সিস্টেম
import-missing-parity = প্যারিটি ডিস্ক, সংযুক্ত নয়। আমদানি বা গ্রহণের প্রয়োজন নেই।
import-unusable = ব্যবহারযোগ্য নয়
import-missing-missing = অ্যারের কনফিগারেশনে নাম দেওয়া হয়েছে কিন্তু সংযুক্ত নয়।
import-missing-zfs = ZFS ধারণ করে, যা একটি গৃহীত অ্যারে ব্যবহার করতে পারে না।
import-missing-reiserfs = ReiserFS ধরে রাখে, যা এই সার্ভার পড়তে পারে না।
import-missing-unrecognised = এর বিষয়বস্তু স্বীকৃত নয়{ $detail ->
    [none] .
   *[other]: { $detail }।
}
import-adopt-incomplete = প্রতিটি ডিস্কে অ্যারের কনফিগারেশনের নাম এটি গ্রহণ করার জন্য প্রয়োজন। অনুপস্থিত ডিস্কগুলিকে সংযুক্ত করুন, বা অন্যের ফাইলগুলি দেখতে শুধুমাত্র পঠনযোগ্য আমদানি করুন৷
import-encrypted = এনক্রিপ্ট করা ডিস্ক
import-encrypted-hint = তালাবদ্ধ। আপনাকে Unraid পাসফ্রেজের জন্য জিজ্ঞাসা করা হবে।
import-unlocked-read-only = শুধুমাত্র পড়ার জন্য আনলক করা হয়েছে
import-unlocked-read-write = দত্তক নেওয়ার জন্য আনলক করা হয়েছে
import-lock = লক করুন
import-locked = ডিস্ক আবার লক করা হয়
import-unlock = আনলক করুন
import-unlock-title = আনলক করুন { $name }
import-unlock-import = Unraid-এ অ্যারে শুরু করতে আপনি যে পাসফ্রেজটি ব্যবহার করেন তা লিখুন। ডিস্কগুলি শুধুমাত্র পড়ার জন্য খোলা হয়; তাদের কিছুই পরিবর্তন হয় না। পাসফ্রেজ সংরক্ষণ করা হয় না. মূল ফাইলগুলি এখনও সমর্থিত নয়৷
import-unlock-adopt = Unraid-এ অ্যারে শুরু করতে আপনি যে পাসফ্রেজটি ব্যবহার করেন তা লিখুন। ডিস্কগুলি গ্রহণের জন্য রিড-রাইট খোলা হয়। পাসফ্রেজটি সংরক্ষণ করা হয় না, তাই আপনি প্রতিটি পুনঃসূচনা করার পরে এটি আবার লিখবেন। মূল ফাইলগুলি এখনও সমর্থিত নয়৷
unlock-passphrase = পাসফ্রেজ
unlock-passphrase-hint = কেস-সংবেদনশীল, ঠিক যেভাবে আপনি এটি আনরাইডে প্রবেশ করেন
plan-missing-disks = { $count ->
    [one]{ $disks } অনুপস্থিত বা ব্যবহারযোগ্য নয়, তাই এর ফাইলগুলি উপস্থিত হবে না৷
   *[other]{ $disks } অনুপস্থিত বা ব্যবহারযোগ্য নয়, তাই তাদের ফাইল প্রদর্শিত হবে না।
}

## Users

users-title = ব্যবহারকারীদের
users-description = আপনার অ্যাকাউন্ট, এবং যারা এই সার্ভার ব্যবহার করতে পারেন।
users-everyone = সবাই
users-add = নতুন ব্যবহারকারী
user-name = নাম
user-role = ভূমিকা
user-password = পাসওয়ার্ড
user-password-hint = কমপক্ষে 12টি অক্ষর
user-password-title = { $name } এর জন্য পাসওয়ার্ড সেট করুন
user-password-save = পাসওয়ার্ড সেট করুন
user-password-set = { $name } সেটের জন্য পাসওয়ার্ড
user-remove = সরান
user-remove-title = { $name } সরান?
user-remove-body = তারা আর সাইন ইন বা শেয়ার খুলতে পারবে না। তাদের ফাইল রয়ে গেছে।
user-added = { $name } যোগ করা হয়েছে
user-removed = { $name } সরানো হয়েছে
user-you = আপনি
role-admin = প্রশাসক
role-member = সদস্য
snapshot-auto-hourly = ঘণ্টার স্ন্যাপশট
snapshot-auto-daily = প্রতিদিনের স্ন্যাপশট
snapshot-auto-weekly = সাপ্তাহিক স্ন্যাপশট
snapshot-auto-monthly = মাসিক স্ন্যাপশট

## Account and share passwords

nav-account = অ্যাকাউন্ট
account-title = অ্যাকাউন্ট
account-description = আপনার সাইন-ইন, দ্বি-পদক্ষেপ সাইন-ইন এবং পাসওয়ার্ড শেয়ার করুন।
account-shares-title = শেয়ার
account-yours = আপনার অ্যাকাউন্ট
account-signed-in = এখন সাইন ইন করুন
account-password-hint = এই ড্যাশবোর্ডে সাইন ইন করার জন্য
account-password-title = আপনার সাইন ইন পাসওয়ার্ড পরিবর্তন করুন
account-password-current = বর্তমান পাসওয়ার্ড
account-password-new = নতুন পাসওয়ার্ড
account-password-sessions = আপনি এখানে সাইন ইন থাকুন. আপনি সাইন আউট হওয়ার সাথে সাথে সাইন ইন করা অন্য প্রতিটি ব্রাউজার এবং ডিভাইস৷
account-password-changed = সাইন-ইন পাসওয়ার্ড পরিবর্তন করা হয়েছে
account-totp = দ্বি-পদক্ষেপ সাইন-ইন
account-totp-hint = সাইন-ইন আপনার ফোনে একটি প্রমাণীকরণকারী অ্যাপ থেকে একটি কোডের জন্যও জিজ্ঞাসা করে
account-totp-on-badge = চালু
account-totp-off-badge = বন্ধ
account-totp-short = দ্বি-পদক্ষেপ সাইন-ইন
account-totp-turn-on = চালু করুন
account-totp-turn-off = বন্ধ করুন
account-totp-on-title = দ্বি-পদক্ষেপ সাইন-ইন চালু করুন
account-totp-scan = একটি প্রমাণীকরণকারী অ্যাপ দিয়ে এই কোডটি স্ক্যান করুন, তারপরে এটি দেখানো ছয়-সংখ্যার কোডটি লিখুন।
account-totp-qr = আপনার প্রমাণীকরণকারী অ্যাপের জন্য QR code
account-totp-manual = অথবা অ্যাপে এই কী টাইপ করুন:
account-totp-codes-title = আপনার পুনরুদ্ধার কোড সংরক্ষণ করুন
account-totp-codes-body = আপনি আপনার ফোন হারিয়ে ফেললে প্রতিটি কোড আপনাকে একবার সাইন ইন করে। তাদের কোথাও নিরাপদ রাখুন: সেগুলি এখনই দেখানো হয়েছে৷
account-totp-codes-saved = আমি তাদের রক্ষা করেছি
account-totp-off-title = দ্বি-পদক্ষেপ সাইন-ইন বন্ধ করবেন?
account-totp-off-body = আপনার প্রমাণীকরণকারী অ্যাপ থেকে একটি কোড লিখুন। সাইন-ইন করে তারপর শুধুমাত্র আপনার পাসওয়ার্ড চাইবে।
account-totp-off-done = দ্বি-পদক্ষেপ সাইন-ইন বন্ধ
share-password = শেয়ার পাসওয়ার্ড
share-password-why = শেয়ারগুলি একটি পৃথক পাসওয়ার্ড ব্যবহার করে, কারণ ফাইল শেয়ারিং এটিকে আপনার সাইন-ইন পাসওয়ার্ডের চেয়ে কম নিরাপদে সঞ্চয় করে৷
share-password-none = সেট করা নেই · শেয়ার খুলতে পারে না
share-password-none-short = কোনো শেয়ার পাসওয়ার্ড নেই
share-password-set = সেট · তাদের অ্যাক্সেস আছে শেয়ার খোলে
share-password-set-self = আপনি যে শেয়ারগুলি খুলতে পারেন তার জন্য সেট করুন৷
share-password-generate = তৈরি করুন
share-password-choose = বেছে নিন...
share-password-choose-title = একটি শেয়ার পাসওয়ার্ড চয়ন করুন
share-password-save = সংরক্ষণ করুন
share-password-turn-off = বন্ধ করুন
share-password-generated-title = নতুন শেয়ার পাসওয়ার্ড
share-password-generated-body = আপনার কম্পিউটার যখন একটি শেয়ারে সাইন ইন করতে বলে তখন { $name } নামের এই পাসওয়ার্ডটি ব্যবহার করুন৷ এটা শুধুমাত্র এখন দেখানো হয়.
share-password-copy = কপি করুন
share-password-copied = কপি করা হয়েছে
share-password-copy-failed = এখানে অনুলিপি পাওয়া যায় না; পরিবর্তে পাসওয়ার্ড নির্বাচন করুন।
share-password-done = সম্পন্ন
share-password-saved = শেয়ার পাসওয়ার্ড সংরক্ষিত
share-password-removed = শেয়ার অ্যাক্সেস বন্ধ করা হয়েছে
share-password-failed = শেয়ার পাসওয়ার্ড পরিবর্তন করা হয়নি

## Settings and time zone

nav-settings = সেটিংস
settings-title = সেটিংস
settings-description = পুরো সার্ভারের জন্য সেটিংস।
settings-unavailable = সেটিংস অনুপলব্ধ
settings-time-zone = সময় অঞ্চল
settings-time-zone-hint = দৈনিক, সাপ্তাহিক এবং মাসিক স্ন্যাপশটগুলি এই জোনের দিনগুলিকে অনুসরণ করে, ডেলাইট-সেভিং পরিবর্তনগুলি সহ৷
settings-time-zone-saved = সময় অঞ্চল { $zone } এ সেট করা হয়েছে
settings-time-zone-failed = সময় অঞ্চল পরিবর্তন করা হয়নি
setup-time-zone = সময় অঞ্চল
setup-time-zone-hint = স্ন্যাপশট সময়সূচী এই জোনের দিনগুলি অনুসরণ করে৷ আপনি সেটিংসে পরে এটি পরিবর্তন করতে পারেন।

## Apps

nav-apps = অ্যাপস
apps-title = অ্যাপস
apps-description = অ্যাপগুলি enzimOS সার্ভারের জন্য পর্যালোচনা করা হয়েছে এবং এটির সাথে ইনস্টল করা হয়েছে৷ প্রতিটি তার নিজস্বভাবে চলে, শুধুমাত্র স্টোরেজ এবং অ্যাক্সেস সহ এটি ইনস্টল করার আগে এটি দেখায়।
apps-store = স্টোর
apps-installed = { $count ->
    [0]ইনস্টল করা হয়েছে
   *[other]ইনস্টল করা হয়েছে ({ $count })
}
apps-search = অ্যাপস অনুসন্ধান করুন
apps-no-match = কোনো অ্যাপ মেলে না
apps-catalogue-problem = ক্যাটালগ রিফ্রেশ করা যায়নি; শেষটা দেখাচ্ছে
apps-need-pool = প্রথমে একটি পুল তৈরি করুন
apps-need-pool-hint = প্রতিটি অ্যাপ একটি পুলের নিজস্ব ডেটাসেটে তার ডেটা রাখে, তাই আপডেটের আগে এটি স্ন্যাপশট করা যেতে পারে।
apps-badge-installed = ইনস্টল করা হয়েছে
apps-badge-ai = AI ব্যবহার করে
apps-badge-gpu-required = একটি GPU প্রয়োজন
apps-none-installed = এখনো কোনো অ্যাপ নেই
apps-none-installed-hint = দোকান থেকে একটি ইনস্টল করুন.
apps-update-available = { $version } উপলব্ধ
apps-status-running = চলমান
apps-status-starting = শুরু হচ্ছে
apps-status-unhealthy = সাড়া দিচ্ছে না
apps-status-stopped = বন্ধ
apps-open = খুলুন
apps-version-licence = সংস্করণ { $version } · { $licence }
apps-it-may = এটা কি করতে পারে
apps-homepage = প্রকল্প ওয়েবসাইট
apps-manual-migrations = এই অ্যাপের আপডেটগুলি এর ডাটাবেস পরিবর্তন করতে পারে, তাই সেগুলি কখনই স্বয়ংক্রিয়ভাবে ইনস্টল হয় না। এর ডেটা প্রথমে স্ন্যাপশট করা হয়।
apps-install = ইনস্টল করুন
apps-install-title = { $name } ইনস্টল করুন
apps-install-review = { $name } ইনস্টল করবেন?
apps-installed-toast = { $name } ইনস্টল করা হয়েছে
apps-pool = এর ডেটার জন্য পুল
apps-pool-hint = অ্যাপের নিজস্ব ডেটাসেট এখানে তৈরি করা হয় এবং প্রতিটি আপডেটের আগে স্ন্যাপশট করা হয়।
apps-share-rw = অ্যাপটি এই শেয়ারের ফাইলগুলি পড়তে এবং পরিবর্তন করতে পারে।
apps-share-ro = অ্যাপটি শুধুমাত্র এই শেয়ারটি পড়তে পারে।
apps-share-read-only = { $name } (শুধু পড়ার জন্য)
apps-share-missing = প্রথমে "{ $label }" এর জন্য একটি শেয়ার তৈরি করুন৷
apps-restore-queued = আপনার সেটিংস পুনরুদ্ধার করার পরে পুনরায় ইনস্টল করা হচ্ছে
apps-restore-failed = { $reason }
apps-restore-why-download = এটি ডাউনলোড বা শুরু করা যায়নি
apps-restore-why-pool = এর ডেটা পুনরুদ্ধার করা পুলে নেই
apps-restore-why-policy = এটি আর দোকানের নিয়ম পূরণ করে না
apps-restore-why-gone = এটা আর দোকানে নেই
apps-restore-why-port = এর ওয়েব পোর্ট নেওয়া হয়
apps-restore-why-gpu = এটি একটি GPU প্রয়োজন এই সার্ভারের নেই৷
apps-restore-why-other = কিছু ভুল হয়েছে
apps-restore-kept = পুনরুদ্ধার আপনার অ্যাপ ডেটা মুছে ফেলেনি।
apps-restore-kept-pool = এই অ্যাপের ডেটা ধারণ করে এমন পুলটি সংযুক্ত করুন এবং আমদানি করুন, তারপর আবার চেষ্টা করুন৷
apps-restore-section = আপনার সেটিংস ব্যাকআপ থেকে
apps-restore-retry-ask = আবার চেষ্টা করুন...
apps-restore-failed-title = { $name } আবার ইনস্টল করা যায়নি
apps-restore-failed-because = { $reason }.
apps-restore-details = বিবরণ
apps-restore-retry = আবার চেষ্টা করুন
apps-restore-retry-title = আবার { $name } ইনস্টল করবেন?
apps-restore-retry-done = { $name } আবার ইনস্টল করা হয়েছে
apps-badge-restoring = ইনস্টল করা হচ্ছে
apps-badge-restore-failed = ইনস্টল করা যায়নি
apps-gpu = GPU ব্যবহার করুন
apps-gpu-hint = দ্রুত ভিডিও এবং ফটো প্রক্রিয়াকরণ।
apps-gpu-none = এই সার্ভারে কোনো GPU নেই অ্যাপটি ব্যবহার করতে পারে৷
apps-coral = একটি প্রবাল TPU ব্যবহার করুন
apps-coral-hint = সংযুক্ত কোরাল USB বা PCIe TPU এর মাধ্যমে হার্ডওয়্যার অবজেক্ট সনাক্তকরণ।
apps-coral-none = এই সার্ভারের সাথে কোন কোরাল TPU সংযুক্ত নেই।
apps-macvlan-address = ঐচ্ছিক ডেডিকেটেড LAN IP (enzimos-lan macvlan)
apps-macvlan-hint = বিচ্ছিন্ন ব্রিজ মোডের জন্য ফাঁকা ছেড়ে দিন। একটি সংরক্ষিত IPv4 ঠিকানা প্রবেশ করানো হোস্ট নেটওয়ার্কিং ছাড়াই সরাসরি আপনার LAN এ সমস্ত কন্টেইনার শ্রোতাদের উন্মুক্ত করে।
apps-manage-meta = সংস্করণ { $version } · { $dataset } এ ডেটা
apps-update = আপডেট
apps-update-to = { $version } এ আপডেট করুন
apps-update-expands = নতুন সংস্করণটিকেও অনুমতি দেওয়া হবে:
apps-update-snapshot = এর ডেটা প্রথমে স্ন্যাপশট করা হয়; যদি নতুন সংস্করণটি শুরু না হয় তবে পুরানোটি তার ডেটা নিয়ে ফিরে আসে।
apps-update-title = { $name } আপডেট করবেন?
apps-updated = { $name } আপডেট করা হয়েছে
apps-start = শুরু করুন
apps-stop = থামুন
apps-restart = পুনরায় চালু করুন
apps-start-title = { $name } শুরু করবেন?
apps-stop-title = থামবেন { $name }?
apps-restart-title = { $name } পুনরায় আরম্ভ করবেন?
apps-start-done = { $name } শুরু হয়েছে
apps-stop-done = { $name } থামল
apps-restart-done = { $name } পুনরায় চালু হয়েছে
apps-categories = বিভাগ
apps-category-all = সব
apps-category-ai = AI
apps-category-backup = ব্যাকআপ
apps-category-development = উন্নয়ন
apps-category-documents = নথি
apps-category-files = ফাইল
apps-category-home = স্মার্ট হোম
apps-category-media = মিডিয়া
apps-category-monitoring = মনিটরিং
apps-category-music = সংগীত
apps-category-network = নেটওয়ার্ক
apps-category-passwords = পাসওয়ার্ড
apps-category-photos = ছবি
apps-category-productivity = উৎপাদনশীলতা
apps-category-security = নিরাপত্তা
apps-screenshots = স্ক্রিনশট
apps-screenshot-n = { $name } স্ক্রিনশট { $n }
apps-screenshot-previous = পূর্ববর্তী
apps-screenshot-next = পরবর্তী
apps-settings = সেটিংস
apps-settings-title = { $name } সেটিংস
apps-settings-hint = এটি ব্যবহার করে শেয়ার নির্বাচন করুন. এর নিজস্ব ডেটা { $dataset } এ থাকে।
apps-settings-none = এই অ্যাপ্লিকেশন পরিবর্তন করার জন্য কোন সেটিংস নেই.
apps-settings-confirm = সংরক্ষণ করুন এবং পুনরায় চালু করুন
apps-settings-done = { $name } এর নতুন সেটিংসের সাথে পুনরায় চালু হয়েছে৷
step-app-configure = এর সেটিংস সংরক্ষণ করা হচ্ছে...
plan-step-app-configure = নতুন সেটিংস সংরক্ষণ করুন
plan-app-changes = পরিবর্তন
plan-app-share-change = { $label }: { $from } → { $to }
plan-app-gpu-on = GPU ব্যবহার করুন
plan-app-gpu-off = GPU ব্যবহার করা বন্ধ করুন
apps-logs = লগ
apps-version = সংস্করণ { $version }
apps-licence = লাইসেন্স: { $licence }
apps-manage = পরিচালনা করুন
capability-net-bind-service = স্ট্যান্ডার্ড নেটওয়ার্ক পোর্ট ব্যবহার করুন
capability-net-admin = নেটওয়ার্ক সেটিংস পরিবর্তন করুন
capability-net-raw = কাঁচা নেটওয়ার্ক ট্রাফিক পাঠান
capability-net-broadcast = নেটওয়ার্কে সম্প্রচার পাঠান
capability-sys-admin = ব্যবস্থা পরিচালনা করুন
capability-chown = এর ফাইলগুলির মালিক কে তা পরিবর্তন করুন
capability-dac-override = যে কোনো ফাইল খুলুন এটি পৌঁছাতে পারে
capability-fowner = যেকোনো ফাইলের অনুমতি পরিবর্তন করুন
capability-setuid = অন্য ব্যবহারকারীতে স্যুইচ করুন
capability-setgid = অন্য গ্রুপে স্যুইচ করুন
capability-sys-nice = একটি উচ্চ অগ্রাধিকারে চালান
capability-kill = অন্যান্য প্রক্রিয়া বন্ধ করুন
apps-logs-title = { $name } লগ
apps-logs-empty = এখনো কিছু লগ করা হয়নি.
apps-remove = সরান
apps-remove-title = { $name } সরান?
apps-removed = { $name } সরানো হয়েছে
apps-keep-data = এর ডেটা রাখুন
apps-keep-data-hint = { $dataset } থাকে, তাই একটি পুনরায় ইনস্টল এটি ব্যবহার করতে পারে৷
permission-storage-share-ro = "{ $label }" এর জন্য আপনি যে শেয়ারটি বেছে নিয়েছেন তা পড়ুন
permission-storage-share-rw = "{ $label }" এর জন্য আপনি যে শেয়ারটি বেছে নিয়েছেন তা পড়ুন এবং পরিবর্তন করুন
permission-storage-data-rw = নিজের ডেটাসেটে "{ $label }" রাখুন
permission-storage-data-ro = "{ $label }" পড়ুন
permission-gpu-optional = আপনি অনুমতি দিলে GPU ব্যবহার করুন
permission-gpu-required = GPU ব্যবহার করুন
permission-coral-optional = আপনি অনুমতি দিলে একটি সংযুক্ত কোরাল USB/PCIe TPU ব্যবহার করুন
permission-coral-required = একটি সংযুক্ত কোরাল USB/PCIe TPU ব্যবহার করুন
permission-host-network = ডিভাইসগুলি খুঁজে পেতে সরাসরি সার্ভারের নেটওয়ার্ক ব্যবহার করুন৷
permission-macvlan = হোস্ট নেটওয়ার্কিং ছাড়া স্থানীয় ডিভাইস আবিষ্কারের জন্য enzimos-lan (macvlan) এ ঐচ্ছিক উৎসর্গীকৃত LAN ঠিকানা
permission-lan-ports = আপনার হোম নেটওয়ার্কে (পোর্ট { $ports }) ডিভাইস দ্বারা খুঁজে পাওয়া যাবে
permission-capabilities = এই সিস্টেমের সুবিধাগুলি ব্যবহার করুন: { $capabilities }
permission-ai = সার্ভারের AI ব্যবহার করুন
plan-app-version = সংস্করণ
plan-app-web = ওয়েব ঠিকানা
plan-app-share-ro = শেয়ারটি পড়ুন { $share } হিসেবে “{ $label }”
plan-app-share-rw = "{ $label }" হিসাবে ভাগ { $share } পড়ুন এবং পরিবর্তন করুন
plan-app-data = "{ $label }"কে তার নিজস্ব ডেটাসেটে রাখুন, { $dataset }
plan-app-images = { $count ->
    [one]ছবি
   *[other]ছবি ({ $count })
}
plan-app-host-network = এটি সরাসরি সার্ভারের নেটওয়ার্ক ব্যবহার করে। পর্যালোচনা করা কারণ: { $reason }
plan-app-expansions = নতুন সংস্করণটিকেও অনুমতি দেওয়া হবে:
plan-app-migrations = এই আপডেট অ্যাপের ডাটাবেস পরিবর্তন করতে পারে। এর ডেটা প্রথমে স্ন্যাপশট করা হয়।
plan-app-delete-data = { $dataset } এর ডেটা মুছে ফেলা হয়েছে, এর স্ন্যাপশট সহ।
plan-app-keep-data = এর ডেটা { $dataset } এ রাখা হয়।
plan-step-app-dataset = এর ডেটাসেট তৈরি করুন
plan-step-app-pull = ডাউনলোড করুন
plan-step-app-start = এটা শুরু করুন
plan-step-app-health = এটি শুরু হয় তা পরীক্ষা করুন
plan-step-app-snapshot = এর ডেটা স্ন্যাপশট করুন
plan-step-app-rollback-on-failure = যদি এটি উত্তর না দেয়, বর্তমান সংস্করণ এবং এর ডেটাতে ফিরে যান
plan-step-app-stop = এটা বন্ধ করুন
plan-step-app-keep-data = এর ডেটা রাখুন
plan-step-app-delete-data = এর ডেটা মুছুন
step-checking = পরীক্ষা করা হচ্ছে...
step-app-dataset = এর ডেটাসেট তৈরি করা হচ্ছে...
step-app-pull = ডাউনলোড হচ্ছে...
step-app-start = শুরু হচ্ছে...
step-app-health = এটির উত্তরের জন্য অপেক্ষা করা হচ্ছে...
step-app-snapshot = এর ডেটা স্ন্যাপশট করা হচ্ছে...
step-app-rollback = এটা উত্তর দেয়নি; ফিরে যাচ্ছে…
step-app-stop = থামানো হচ্ছে...
step-app-delete-data = এর ডেটা মুছে ফেলা হচ্ছে...
share-password-none-self = সেট করা নেই · আপনি শেয়ার খুলতে পারবেন না
share-password-change = পরিবর্তন...
share-password-change-title = শেয়ার পাসওয়ার্ড পরিবর্তন করুন
share-password-change-body = যে কম্পিউটারগুলি বর্তমান শেয়ার পাসওয়ার্ড সংরক্ষণ করেছে তাদের নতুন একটির প্রয়োজন হবে৷
share-password-off-title = { $name } এর জন্য শেয়ার অ্যাক্সেস বন্ধ করবেন?
share-password-off-body = বর্তমান শেয়ার পাসওয়ার্ড ব্যবহার করে কম্পিউটার আর শেয়ার খুলতে পারবে না।
user-sign-in-password = সাইন-ইন পাসওয়ার্ড
user-sign-in-password-hint = ড্যাশবোর্ডের জন্য। এই অ্যাকাউন্টের প্রতিটি সেশন শেষ হয়।
user-change = পরিবর্তন...
apps-badge-update = আপডেট উপলব্ধ
apps-update-allow = অনুমতি দিন এবং আপডেট করুন
apps-create-pool = একটি পুল তৈরি করুন
plan-app-allowed = এটি করার অনুমতি দেওয়া হবে
expansion-storage = নতুন স্টোরেজ "{ $key }" ব্যবহার করুন
expansion-storage-access = এটি "{ $key }" এর সাথে কী করতে পারে তা পরিবর্তন করুন

## Devices and pairing
nav-devices = ডিভাইস
devices-title = ডিভাইস
devices-description = { $server } এর সাথে যুক্ত কম্পিউটার। সেটিংস › সার্ভার পৃষ্ঠা থেকে একটি কম্পিউটার পেয়ার করুন৷
devices-unavailable = ডিভাইস উপলব্ধ নেই
devices-list-title = পেয়ার করা ডিভাইস
devices-none = কোনো জোড়া কম্পিউটার নেই
devices-none-hint = একটি enzimOS কম্পিউটারে, সেটিংস › সার্ভার খুলুন এবং { $server } চয়ন করুন৷
devices-backups-title = ব্যাকআপ
devices-backups-kept = ব্যাকআপগুলি { $dataset } এ রাখা হয়
devices-backups-kept-hint = প্রতিটি কম্পিউটারের ব্যাকআপ কম্পিউটারে এনক্রিপ্ট করা হয়। সার্ভার তাদের প্রতিদিনের স্ন্যাপশট দুই সপ্তাহ ধরে রাখে।
devices-backups-none = পেয়ার করা কম্পিউটারগুলি এখনও ব্যাক আপ করতে পারে না৷
devices-backups-none-hint = তাদের এনক্রিপ্ট করা ব্যাকআপ চালু রাখতে একটি পুল বেছে নিন।
devices-backups-no-pool = প্রথমে একটি পুল তৈরি করুন; ব্যাকআপ একটি রাখা হয়.
devices-backups-set-up = পুল বেছে নিন...
devices-backups-set-up-title = একটি পুলে ব্যাকআপ রাখুন
devices-backups-set-up-body = এই পুলে একটি নতুন ডেটাসেটে পেয়ার করা কম্পিউটারের ব্যাক আপ। তাদের ব্যাকআপ প্রতিটি কম্পিউটারে এনক্রিপ্ট করা হয়, তাই সার্ভার তাদের পড়তে পারে না।
devices-backups-pool = পুল
devices-backups-set-up-confirm = ব্যাকআপ সেট আপ করুন
devices-backups-ready = পেয়ার করা কম্পিউটারগুলি এখন ব্যাক আপ করতে পারে৷
device-feature-backups = ব্যাকআপ
device-feature-ai = AI
device-feature-files = ফাইল
device-feature-notifications = বিজ্ঞপ্তি
device-seen = দেখা হয়েছে { $when }
device-paired = জোড়া { $when }
device-backups = ব্যাকআপ { $used } ব্যবহার করে
device-backups-of = ব্যাকআপগুলি { $quota } এর { $used } ব্যবহার করে
device-ai-today = { $count ->
    [one]1 AI অনুরোধ আজ
   *[other]{ $count } AI অনুরোধ আজ
}
device-cleanup = পরিষ্কার করার অনুমতি দিন
device-cleanup-until = { $time } পর্যন্ত পুরানো ব্যাকআপ মুছে ফেলতে পারে
device-cleanup-stop = পরিষ্কার করা বন্ধ করুন
device-cleanup-allowed = { $name } এক ঘন্টার জন্য পুরানো ব্যাকআপ মুছে ফেলতে পারে৷
device-cleanup-failed = পরিষ্কার করার অনুমতি দেওয়া হয়নি
device-quota = ব্যাকআপ স্পেস...
device-quota-title = { $name } এর জন্য ব্যাকআপ স্থান
device-quota-label = সর্বাধিক স্থান, GB এ
device-quota-hint = পুলের ফাঁকা স্থান ছাড়া অন্য কোন সীমার জন্য খালি ছেড়ে দিন।
device-quota-invalid = গিগাবাইটের একটি সম্পূর্ণ সংখ্যা লিখুন
device-quota-save = সংরক্ষণ করুন
device-quota-failed = ব্যাকআপ স্থান পরিবর্তন করা হয়নি
device-remove = সরান...
device-remove-title = { $name } সরান?
device-remove-body = এটি আর { $server } এ পৌঁছাতে পারে না। আবার সার্ভার ব্যবহার করতে, এটি আবার জোড়া.
device-remove-backups = এর ব্যাকআপগুলি সার্ভারে থাকে এবং { $account } এর অন্য একটি কম্পিউটার সেগুলি থেকে পুনরুদ্ধার করতে পারে৷
device-remove-files = { $account }-এর শেয়ার পাসওয়ার্ড পরিবর্তন হয়, এবং { $account }-এর অন্যান্য পেয়ার করা কম্পিউটারগুলি নতুনটি পায়৷
device-remove-confirm = সরান
device-removed = { $name } সরানো হয়েছে
device-remove-failed = কম্পিউটার সরানো হয়নি
pairing-code-title = পেয়ারিং { $device }
pairing-code-body = { $account } পেয়ার করছে { $device }। এই কোডটি { $device } এ টাইপ করুন।
pairing-code-label = পেয়ারিং কোড
pairing-code-expires = { $time } এ মেয়াদ শেষ হবে
pairing-code-hint = আপনি যদি এটি শুরু না করে থাকেন তবে কোডটি ভাগ করবেন না এবং জোড়া বাতিল করুন। কোড শুধুমাত্র একটি চেষ্টা জন্য কাজ করে.
pairing-code-hint-console = আপনি যদি এটি শুরু না করেন তবে কোডটি শেয়ার করবেন না। কোড শুধুমাত্র একটি চেষ্টা জন্য কাজ করে.
pairing-code-cancel = পেয়ারিং বাতিল করুন
pairing-cancel-failed = জুটি বাতিল করা হয়নি

## Settings: apps and AI
settings-apps-title = অ্যাপস
settings-plain-ports = হোম নেটওয়ার্কে সরল ওয়েব ঠিকানা
settings-plain-ports-hint = অ্যাপগুলি http://{ $server }.local এবং তাদের নিজস্ব পোর্টেও উত্তর দেয়। শুধুমাত্র তাদের নিরাপদ ঠিকানা ব্যবহার করতে এটি বন্ধ করুন।
settings-plain-ports-open-title = অ্যাপের প্লেইন ওয়েব ঠিকানা খুলবেন?
settings-plain-ports-close-title = অ্যাপের প্লেইন ওয়েব অ্যাড্রেস বন্ধ করবেন?
settings-plain-ports-open = অ্যাপগুলি খুলুন এবং পুনরায় চালু করুন
settings-plain-ports-close = অ্যাপগুলি বন্ধ করুন এবং পুনরায় চালু করুন
settings-plain-ports-opened = অ্যাপের সরল ওয়েব ঠিকানা খোলা আছে
settings-plain-ports-closed = অ্যাপগুলি শুধুমাত্র তাদের নিরাপদ ঠিকানায় উত্তর দেয়
settings-ai-title = AI
settings-ai-ready = পেয়ার করা কম্পিউটার এবং অ্যাপ সার্ভারের AI ব্যবহার করতে পারে
settings-ai-running = চলমান
settings-ai-stopped = চলছে না
settings-ai-models = মডেল: { $models }
settings-ai-no-models = সার্ভারের AI এর কোনো মডেল নেই৷
settings-ai-no-models-hint = পেয়ার করা কম্পিউটার এবং অ্যাপ থেকে এটি ব্যবহার করতে সার্ভারে একটি মডেল যোগ করুন।
settings-ai-off = সার্ভারের AI চলছে না
settings-ai-off-hint = পেয়ার করা কম্পিউটারগুলি তাদের নিজস্ব AI ব্যবহার করতে থাকে। বড় মডেল শেয়ার করতে সার্ভারে AI পরিষেবা ইনস্টল করুন৷
boot-title = বুট এবং ডিস্ক নিরাপত্তা
boot-description = কিভাবে এই সার্ভার শুরু হয় এবং তার সিস্টেম ডিস্ক রক্ষা করে।
boot-on = চালু
boot-off = বন্ধ
boot-unavailable = অনুপলব্ধ
boot-secure = নিরাপদ বুট
boot-secure-on = ফার্মওয়্যার শুধুমাত্র স্বাক্ষরিত বুট সফ্টওয়্যার শুরু করে, এবং সিস্টেমটিকে অবশ্যই এই সার্ভারের নিজস্ব কী বহন করতে হবে।
boot-secure-off = ফার্মওয়্যারে বন্ধ করা হয়েছে, তাই সার্ভারটি এমন সফ্টওয়্যারও শুরু করবে যা এটির জন্য স্বাক্ষরিত নয়৷
boot-secure-unavailable = এই সার্ভারের ফার্মওয়্যারের কোনো Secure Boot নেই, অথবা এটি লিগ্যাসি (BIOS) মোডে শুরু হয়েছে৷
boot-lockdown = কার্নেল লকডাউন
boot-lockdown-on = স্বাক্ষরবিহীন কার্নেল মডিউল এবং চলমান কার্নেল পরিবর্তন করার অন্যান্য উপায়গুলিকে ব্লক করে, এমনকি প্রশাসকদের জন্যও।
boot-lockdown-off = বন্ধ: লকডাউন enzimOS সার্ভারের অংশ হওয়ার আগে এই সার্ভারটি ইনস্টল করা হয়েছিল, অথবা এটি একটি ভিন্ন সিস্টেম শুরু করেছে৷
boot-disk = সিস্টেম ডিস্ক এনক্রিপশন
boot-encrypted = এনক্রিপ্ট করা
boot-not-encrypted = এনক্রিপ্ট করা হয়নি
boot-disk-encrypted = সিস্টেম এবং এই সার্ভারের কীগুলি এনক্রিপ্ট করা হয়েছে৷ অন্যান্য ডিস্কের স্টোরেজ পুল এটি দ্বারা এনক্রিপ্ট করা হয় না।
boot-disk-plain = সিস্টেম ডিস্ক এনক্রিপ্ট করতে সার্ভারটি পুনরায় ইনস্টল করুন। অন্যান্য ডিস্কে স্টোরেজ পুল রাখা হয়।
boot-unlock = শুরুতে আনলক করা হচ্ছে
boot-unlock-automatic = স্বয়ংক্রিয়
boot-unlock-setting-up = স্থাপন করা হচ্ছে
boot-unlock-recovery = পুনরুদ্ধার কী
boot-unlock-sealed = TPM ডিস্ক আনলক করে যখন সার্ভার তার নিজস্ব স্বাক্ষরিত সিস্টেম শুরু করে, আপডেটের পরেও। যদি বুট সেটআপ পরিবর্তন হয়, সার্ভার তার পুনরুদ্ধার কী জন্য জিজ্ঞাসা করে।
boot-unlock-first-start = স্বয়ংক্রিয়ভাবে আনলক হয়। পরবর্তী শুরুতে সেটআপ শেষ হয়।
boot-unlock-custom = TPM ড্যাশবোর্ডের বাইরে তৈরি একটি সেটআপ দিয়ে ডিস্কটিকে আনলক করে।
boot-unlock-none = প্রতিটি শুরুতে সার্ভারের স্ক্রিনে পুনরুদ্ধার কী টাইপ করুন, বা নীচে স্বয়ংক্রিয় আনলকিং সেট আপ করুন৷
boot-unlock-no-tpm = এই সার্ভারের কোন TPM নেই: প্রতিটি শুরুতে সার্ভারের স্ক্রিনে পুনরুদ্ধার কী টাইপ করুন।
boot-rebind = আবার স্বয়ংক্রিয় আনলকিং সেট আপ করুন
boot-rebind-hint = সার্ভার শুরুতে তার পুনরুদ্ধার কী জিজ্ঞাসা করার পরে, উদাহরণস্বরূপ Secure Boot বা ফার্মওয়্যার আপডেট চালু করার পরে।
boot-rebind-button = সেট আপ...
boot-rebind-title = আবার স্বয়ংক্রিয়ভাবে আনলক করবেন?
boot-rebind-body = TPM ডিস্কটিকে আনলক করবে যখনই সার্ভারটি এই সময় শুরু হওয়ার পথে শুরু করবে। ইনস্টল করার সময় আপনি যে পুনরুদ্ধার কী লিখেছিলেন তা লিখুন। এটা সংরক্ষণ করা হয় না.
boot-recovery-key = পুনরুদ্ধার কী
boot-rebind-confirm = সেট আপ করুন
boot-rebind-done = ডিস্ক আবার স্বয়ংক্রিয়ভাবে আনলক হয়
boot-enable-title = Secure Boot চালু করুন
boot-enable-note = Secure Boot চালু করলে সার্ভার কীভাবে শুরু হয় তা পরিবর্তন করে, তাই শুরুতে এটি তার পুনরুদ্ধার কী জানতে চায়। চাবি প্রস্তুত রাখুন, তারপর আবার এখানে স্বয়ংক্রিয় আনলকিং সেট আপ করুন৷
boot-enable-firmware = একটি স্ক্রীন এবং কীবোর্ড সংযুক্ত করুন, সার্ভার পুনরায় চালু করুন এবং এর ফার্মওয়্যার সেটিংসে Secure Boot চালু করুন। যদি এটি শুরু না হয় তবে সেখানে তৃতীয় পক্ষের (Microsoft UEFI CA) শংসাপত্রের অনুমতি দিন।
boot-enable-mok = পরবর্তী শুরুতে, নীল MOK ম্যানেজার উপস্থিত হলে একটি কী টিপুন। "ডিস্ক থেকে এনরোল কী" নির্বাচন করুন, বুট পার্টিশন বাছুন, তারপর ENROLL_THIS_KEY.cer।
boot-enable-fingerprint = আঙ্গুলের ছাপটি পরীক্ষা করুন:
boot-enable-reboot = নিশ্চিত করুন, তারপর রিবুট নির্বাচন করুন।

## System updates
updates-title = আপডেট
updates-unavailable = আপডেট অনুপলব্ধ
updates-description = কোন রিলিজ এই সার্ভার রান, এবং যখন এটি আপডেট.
updates-release = রিলিজ { $sequence } · { $released }
updates-release-unknown = রিলিজ জানা নেই
updates-checking = আপডেটের জন্য পরীক্ষা করা হচ্ছে...
updates-never-checked = এখনও চেক করা হয়নি.
updates-check-error = শেষ চেক ব্যর্থ হয়েছে: { $error }
updates-available = রিলিজ { $sequence } উপলব্ধ।
updates-up-to-date = আপ টু ডেট { $when } চেক করা হয়েছে।
updates-check = এখন পরীক্ষা করুন
updates-checking-short = পরীক্ষা করা হচ্ছে...
updates-check-failed = আপডেটের জন্য চেক করা যায়নি
updates-install = আপডেট...
updates-install-title = রিলিজ { $sequence } ইনস্টল করুন
updates-install-confirm = আপডেট এবং পুনরায় চালু করুন
updates-installed = আপডেট ইনস্টল করা হয়. সার্ভার পুনরায় চালু হয়।
updates-restore-point = পুনরুদ্ধার বিন্দু
updates-restore-point-hint = সিস্টেমটি যেমন ছিল রিলিজ { $sequence } এর সাথে, সংরক্ষিত { $when }। আপনার ডেটা এর অংশ নয়।
updates-restore-point-hint-unknown = সিস্টেমটি শেষ আপডেটের আগে যেমন ছিল, সেভ করা হয়েছে { $when }। আপনার ডেটা এর অংশ নয়।
updates-no-restore-point = এখনও কোনো পুনরুদ্ধার পয়েন্ট নেই
updates-no-restore-point-hint = প্রতিটি আপডেট সিস্টেমটিকে আগের মতো সংরক্ষণ করে, যাতে আপনি ফিরে যেতে পারেন। শুধু শেষটা রাখা হয়।
updates-roll-back = রোল ব্যাক…
updates-roll-back-title = পুনরুদ্ধার পয়েন্টে ফিরে যান
updates-roll-back-confirm = রোল ব্যাক এবং রিস্টার্ট করুন
updates-rolling-back = সার্ভার পুনরায় চালু হয় এবং পুনরুদ্ধার পয়েন্টে ফিরে আসে।
updates-automatic = স্বয়ংক্রিয় আপডেট
updates-automatic-hint-on = প্রতিদিন এই সময়ে নতুন রিলিজ ইনস্টল করে, তারপর পুনরায় চালু হয়। অ্যাপগুলি কয়েক মিনিটের জন্য বন্ধ হয়ে যায়।
updates-automatic-hint-off = বন্ধ আপনি যখন চয়ন করেন তখনই আপডেটগুলি ইনস্টল হয়৷
updates-automatic-time = দিনের সময়
updates-schedule-failed = স্বয়ংক্রিয় আপডেট পরিবর্তন করা যায়নি
updates-custom = কাস্টম
updates-custom-source = আপডেট অন্য উৎস থেকে আসে
updates-custom-source-hint = { $url }, কী দ্বারা স্বাক্ষরিত { $key }।
updates-default-source = ডিফল্ট উৎস ব্যবহার করুন
updates-default-source-title = enzim.dev থেকে আবার আপডেট নিন
updates-default-source-done = enzim.dev থেকে আবার আপডেট আসে।
updates-unsupported = এই সার্ভার নিজেকে আপডেট করতে পারে না
updates-unsupported-hint = আপডেট বিদ্যমান থাকার আগে এটি ইনস্টল করা হয়েছিল। আপডেট পেতে, এটি পুনরায় ইনস্টল করুন। অন্যান্য ডিস্কে পুল রাখা হয় এবং আবার আমদানি করা যায়। সেটিংস, অ্যাকাউন্ট এবং জোড়া কম্পিউটার আবার সেট আপ করা হয়.
updates-reinstall-needed = পুনরায় ইনস্টল করা প্রয়োজন
plan-update-released = মুক্তি পেয়েছে
plan-update-restore-point = সিস্টেমটি এখন যেমন রয়েছে তা পুনরুদ্ধার পয়েন্ট হিসাবে রাখা হয়েছে। যদি আপডেট করা সিস্টেমটি শুরু না হয় তবে সার্ভারটি নিজেই এটিতে ফিরে আসে।
plan-update-restore-point-replaced = সিস্টেমটি বর্তমানে বর্তমান পুনরুদ্ধার পয়েন্টটি প্রতিস্থাপন করে। যদি আপডেট করা সিস্টেমটি শুরু না হয় তবে সার্ভারটি নিজেই এটিতে ফিরে আসে।
plan-update-restart = আপডেট ইনস্টল করা হলে সার্ভার পুনরায় চালু হয়।
plan-update-restart-apps = আপডেট ইনস্টল করা হলে সার্ভার পুনরায় চালু হয়। { $apps } থামুন এবং পরে আবার শুরু করুন।
plan-update-packages = { $count ->
    [one]1টি প্যাকেজ পরিবর্তন
   *[other]{ $count } প্যাকেজ পরিবর্তন
}
plan-update-new = নতুন, { $version }
plan-rollback-target = ফিরে আসে
plan-rollback-to-unknown = শেষ আপডেটের আগে সিস্টেমটি যেমন ছিল
plan-rollback-keeps = পুল, শেয়ার, স্ন্যাপশট এবং অ্যাপের ডেটা পরিবর্তন করা হয় না।
plan-rollback-undoes = আপডেট পূর্বাবস্থায় ফেরার পর থেকে করা সেটিংস, অ্যাকাউন্ট এবং পেয়ার করা কম্পিউটারে পরিবর্তন করা হয়েছে৷
plan-rollback-restart = শেষ করতে সার্ভার পুনরায় চালু হয়।
plan-rollback-restart-apps = শেষ করতে সার্ভার পুনরায় চালু হয়। { $apps } থামুন এবং পরে আবার শুরু করুন।
step-update-verify = আপডেটটি আসল কিনা তা পরীক্ষা করা হচ্ছে...
step-update-download = আপডেট ডাউনলোড হচ্ছে...
step-apps-stop = অ্যাপগুলি বন্ধ করা হচ্ছে...
step-restore-point = একটি পুনরুদ্ধার পয়েন্ট সংরক্ষণ করা হচ্ছে...
step-update-install = আপডেট ইনস্টল করা হচ্ছে...
step-boot-update = নতুন সিস্টেম শুরু করার জন্য প্রস্তুত হচ্ছে...
step-restart = রিস্টার্ট হচ্ছে...

## Linked servers
nav-servers = সার্ভার
nav-network = নেটওয়ার্ক
servers-title = সার্ভার
servers-description = এই সার্ভার এবং enzimOS সার্ভার এর সাথে লিঙ্ক করা আছে। লিঙ্ক করার জন্য উভয় সার্ভারের একজন প্রশাসকের প্রয়োজন।
servers-link = একটি সার্ভার লিঙ্ক করুন
servers-unavailable = সার্ভারগুলি অনুপলব্ধ৷
servers-this = এই সার্ভার
servers-linked-by = { $host } · { $account } { $when } দ্বারা সংযুক্ত
servers-none = অন্য কোন সার্ভার লিঙ্ক করা হয় না
servers-none-hint = এখানে এবং সেই সার্ভারের সার্ভার পৃষ্ঠা উভয়ই দেখতে অন্য একটি enzimOS সার্ভার লিঙ্ক করুন৷
servers-open = খুলুন
servers-unlink = লিঙ্কমুক্ত করুন...
servers-unlink-title = { $name } লিঙ্কমুক্ত করবেন?
servers-unlink-body = { $name } এবং { $server } একে অপরকে দেখানো বন্ধ করে। উভয় সার্ভারে কিছুই মুছে ফেলা হয় না, এবং আপনি তাদের আবার লিঙ্ক করতে পারেন।
servers-unlink-confirm = লিঙ্কমুক্ত করুন
servers-unlinked = { $name } লিঙ্কমুক্ত করা হয়েছে
servers-unlink-failed = সার্ভার আনলিঙ্ক করা যায়নি
servers-linked = { $name } লিঙ্ক করা হয়েছে
servers-state-good = ভাল
servers-state-attention = মনোযোগ প্রয়োজন
servers-state-unreachable = উত্তর দিচ্ছে না
servers-state-unlinked = সেখানে লিঙ্কমুক্ত করা হয়েছে
servers-unreachable-hint = এটা উত্তর দেয়নি। এটি বন্ধ বা অন্য নেটওয়ার্কে থাকতে পারে।
servers-unreachable-since = শেষ উত্তর দেওয়া হয়েছে { $when } এটি বন্ধ বা অন্য নেটওয়ার্কে থাকতে পারে।
servers-unlinked-hint = এটি আর এই সার্ভার গ্রহণ করে না। এটিকে এখানে আনলিঙ্ক করুন, আপনি চাইলে আবার লিঙ্ক করুন।
servers-apps = অ্যাপস
servers-apps-running = { $installed } এর মধ্যে { $running } চলছে
servers-computers = কম্পিউটার
servers-computers-count = { $count ->
    [one]1 জোড়া
   *[other]{ $count } জোড়া হয়েছে
}
servers-processor = প্রসেসর
servers-memory = স্মৃতি
servers-of = { $total } এর { $used }
servers-pool-used = { $name } এ ব্যবহৃত স্থান
servers-no-pools = এখনো কোনো পুল নেই।
servers-version-uptime = সংস্করণ { $version } · { $uptime } এর জন্য চলছে
servers-link-title = একটি সার্ভার লিঙ্ক করুন
servers-link-body = অন্য সার্ভারের অ্যাডমিনিস্ট্রেটর অ্যাকাউন্ট দিয়ে সাইন ইন করুন। সেই সার্ভার তারপর তার ড্যাশবোর্ড এবং স্ক্রিনে একটি ছয়-সংখ্যার কোড দেখায়, যা আপনি এখানে টাইপ করেন।
servers-link-looking = এই নেটওয়ার্কে সার্ভার খুঁজছেন...
servers-link-nearby = এই নেটওয়ার্কে সার্ভার
servers-link-address = সার্ভার
servers-link-address-hint = এর নাম, যেমন nas.local, বা এর ঠিকানা।
servers-link-account = যে সার্ভারে প্রশাসক
servers-link-account-hint = অন্য সার্ভারে একটি অ্যাকাউন্ট, এটিতে নয়।
servers-link-totp = যে অ্যাকাউন্ট তার দ্বিতীয় ফ্যাক্টর প্রয়োজন.
servers-link-totp-label = প্রমাণীকরণকারী অ্যাপ থেকে কোড
servers-link-continue = চালিয়ে যান
servers-link-code-title = { $server } থেকে কোড লিখুন
servers-link-code-body = { $server } এখন তার ড্যাশবোর্ড এবং তার নিজস্ব স্ক্রিনে একটি ছয়-সংখ্যার কোড দেখায়৷ এটি এখানে টাইপ করুন.
servers-link-code = কোড
servers-link-confirm = লিঙ্ক
servers-link-unreachable = অন্য সার্ভার উত্তর দেয়নি। এর নাম চেক করুন এবং এটি এই নেটওয়ার্কে চালু আছে।
pairing-link-title = { $device } লিঙ্ক করতে চায়
pairing-link-body = { $account } সার্ভার { $device } এর সাথে লিঙ্ক করছে৷ এই কোডটি { $device } এ টাইপ করুন।
pairing-link-hint = আপনি যদি এটি শুরু না করে থাকেন তবে কোডটি শেয়ার করবেন না এবং লিঙ্কটি বাতিল করুন। কোড শুধুমাত্র একটি চেষ্টা জন্য কাজ করে.
pairing-link-hint-console = আপনি যদি এটি শুরু না করেন তবে কোডটি শেয়ার করবেন না। কোড শুধুমাত্র একটি চেষ্টা জন্য কাজ করে.
pairing-link-cancel = লিঙ্ক করবেন না

## Changing a pool's layout

vdev-mirror = { $count } ডিস্কের আয়না
vdev-raidz1 = { $count } ডিস্কের RAIDZ1
vdev-raidz2 = { $count } ডিস্কের RAIDZ2
vdev-raidz3 = { $count } ডিস্কের RAIDZ3
vdev-disk = একটি ডিস্ক
vdev-role-data = ডেটা · { $kind }
vdev-role-special = বিশেষ (মেটাডেটা এবং ছোট ফাইল) · { $kind }
vdev-role-cache = ক্যাশে পড়ুন · { $kind }
vdev-role-log = লগ লিখুন · { $kind }
vdev-role-spare = অতিরিক্ত · { $kind }
vdev-role-dedup = ডিডআপ টেবিল · { $kind }
pool-activity = ব্যাকগ্রাউন্ডে কাজ করছি
pool-cache-remove = সরান
pool-change = পুল পরিবর্তন করুন...
pool-change-title = পরিবর্তন করুন { $name }
pool-change-advanced = উন্নত
pool-datasets = ডেটাসেট
pool-change-special-disks = 2 বা 3 SSD বেছে নিন
pool-change-cache-disks = একটি SSD চয়ন করুন
pool-change-no-ssds = কোনো খালি এসএসডি নেই। মেটাডেটার জন্য একটি রিড ক্যাশে এবং দ্রুত এসএসডি শুধুমাত্র এসএসডিগুলিতে সহায়তা করে, তাই হার্ড ডিস্কগুলি অফার করা হয় না।
pool-change-disks = { $count ->
    [one]একটি ডিস্ক চয়ন করুন
   *[other]{ $count } ডিস্ক বা আরও বেশি নির্বাচন করুন
}
pool-change-no-disks = কোন খালি ডিস্ক. সার্ভারে একটি ডিস্ক যোগ করুন, অথবা ডিস্কের অধীনে পুরানো ডেটা সহ একটি মুছুন।
pool-change-cache = একটি SSD রিড ক্যাশে যোগ করুন
pool-change-cache-why = একটি দ্রুত ডিস্কে প্রায়শই পড়া ফাইলগুলির কপি রাখে। নিরাপদ: যদি ডিস্ক ব্যর্থ হয়, কিছুই হারিয়ে যায় না, তাই একটি ডিস্ক যথেষ্ট।
pool-change-cache-title = { $name } এ একটি রিড ক্যাশে যোগ করুন
pool-change-cache-hint = একটি দ্রুত ডিস্ক চয়ন করুন, যেমন একটি NVMe SSD৷ আপনি প্রায়শই খোলা ফাইলগুলি পড়ার গতি বাড়িয়ে তোলে; লেখা দ্রুত হয় না।
pool-change-cache-confirm = মুছে ফেলুন এবং ক্যাশে হিসাবে যোগ করুন
pool-change-cache-done = রিড ক্যাশে { $name } এ যোগ করা হয়েছে
pool-change-space = আরও জায়গার জন্য ডিস্ক যোগ করুন
pool-change-space-why = বাকি পুলের মতো একই সুরক্ষা সহ ডিস্কের একটি গ্রুপ যুক্ত করে।
pool-change-space-title = { $name } এ ডিস্ক যোগ করুন
pool-change-space-hint = { $count ->
    [one]একটি ডিস্ক যোগ করুন। পুলটি তার সমস্ত ডিস্কে নতুন ফাইল ছড়িয়ে দেয়।
   *[other]{ $count } ডিস্ক বা তার বেশি যোগ করুন, পুলের অন্যান্য ডিস্কের মতোই রাখা হয়। একই আকারের ডিস্ক কোন স্থান নষ্ট করে না।
}
pool-change-space-single-warning = এই পুল কোন কপি আছে. একটি ডিস্ক যোগ করা স্থান যোগ করে, কিন্তু উভয় ডিস্ক হারানো পুরো পুল হারায়। একটি অনুলিপি রাখার পরিবর্তে একটি মিরর ডিস্ক যোগ করুন।
pool-change-space-confirm = মুছুন এবং যোগ করুন
pool-change-space-done = { $name } এ ডিস্ক যোগ করা হয়েছে
pool-change-attach-raidz = RAIDZ-এ একটি ডিস্ক যোগ করুন
pool-change-attach-raidz-why = RAIDZ সম্প্রসারণ: পুলটি অনলাইনে থাকাকালীন প্রায় এক ডিস্কের স্থান বৃদ্ধি পায়। আগে লেখা ফাইলগুলি তাদের পুরানো প্যারিটি লেআউট পুনঃলিখন না হওয়া পর্যন্ত রাখে।
pool-change-attach-mirror = একটি মিরর ডিস্ক যোগ করুন
pool-change-attach-mirror-why = অন্য ডিস্কে সবকিছুর সম্পূর্ণ অনুলিপি রাখে, তাই পুলটি একটি হারাতে বেঁচে যায়।
pool-change-attach-title = { $name } এ একটি ডিস্ক যোগ করুন
pool-change-attach-hint = অন্তত পুলের ডিস্কের মতো বড় একটি ডিস্ক বেছে নিন। পটভূমিতে অনুলিপি চালানো হয়; পুলটি ব্যবহারযোগ্য থাকে।
pool-change-attach-confirm = মুছুন এবং যোগ করুন
pool-change-attach-done = { $name } নতুন ডিস্ক নিচ্ছে
pool-change-upgrade = একটি বড় ডিস্ক দিয়ে প্রতিস্থাপন করুন
pool-change-upgrade-why = পুল তার সুরক্ষা রাখে যখন একটি সময়ে একটি অদলবদল ডিস্ক. একবার একটি গ্রুপের প্রতিটি ডিস্ক বড় হলে, পুলটি নিজেই বৃদ্ধি পায়।
pool-change-upgrade-title = { $name } এর একটি ডিস্ক একটি বড় দিয়ে প্রতিস্থাপন করুন
pool-change-upgrade-hint = পুরানো ডিস্কটি ব্যবহারে থাকে যতক্ষণ না নতুন একটি সম্পূর্ণ অনুলিপি ধারণ করে, তারপরে আপনি এটি মুছে না দেওয়া পর্যন্ত এটি তার পুরানো ডেটা সহ পুলটি ছেড়ে যায়। অন্যদের একইভাবে প্রতিস্থাপন করুন।
pool-change-upgrade-old = ডিস্ক বের করতে হবে
pool-change-upgrade-new = আরো বড় ডিস্ক লাগাতে হবে
pool-change-upgrade-confirm = নতুন ডিস্ক মুছে ফেলুন এবং প্রতিস্থাপন করুন
pool-change-upgrade-done = { $name } এখন বড় ডিস্ক ব্যবহার করে
pool-change-special = ফোল্ডার তালিকা এবং ছোট ফাইলের জন্য দ্রুত SSD যোগ করুন
pool-change-special-why = দ্রুত SSD-এ পুলের মেটাডেটা এবং 64 KB পর্যন্ত ফাইল রাখে। শুধুমাত্র মিরর করা: এটি হারিয়ে গেলে, পুরো পুলটি হারিয়ে যায়।
pool-change-special-title = { $name } এ দ্রুত SSD যোগ করুন
pool-change-special-hint = দুই বা তিনটি SSD নির্বাচন করুন; তারা একটি আয়না হয়ে ওঠে। ফোল্ডার তালিকা এবং ছোট ফাইল দ্রুত হয়.
pool-change-special-warning = বিশেষ vdev ভালোর জন্য পুলের অংশ হয়ে যায়। যদি এর সমস্ত ডিস্ক ব্যর্থ হয়, { $name } এর প্রতিটি ফাইল হারিয়ে যায়, এমনকি অন্য ডিস্কেও। ভালো SSD ব্যবহার করুন, কখনোই USB ডিস্ক নয়।
pool-change-special-confirm = মুছে ফেলুন এবং SSD যোগ করুন
pool-change-special-done = { $name } এ দ্রুত SSD যোগ করা হয়েছে
pool-change-remove-cache-title = { $name } থেকে রিড ক্যাশে সরান?
pool-change-remove-cache-hint = কিছুই হারিয়ে যায় না: ক্যাশে শুধুমাত্র কপি ধারণ করে। আপনি এটি মুছে ফেলা পর্যন্ত ডিস্ক তার পুরানো তথ্য রাখে।
pool-change-remove-cache-confirm = সরান
pool-change-remove-cache-done = পড়া ক্যাশে { $name } থেকে সরানো হয়েছে
pool-change-delete = এই পুল মুছুন
pool-change-delete-why = পুল এবং এর শেয়ারগুলি সরিয়ে দেয় এবং এর ডিস্কগুলি মুক্ত করে। ডিস্কগুলি এখনও পঠনযোগ্য ডেটা ধরে রাখতে পারে যতক্ষণ না আপনি সেগুলি মুছে ফেলছেন।
pool-change-delete-title = { $name } মুছবেন?
pool-change-delete-hint = পর্যালোচনা { $name } এর উপর নির্ভর করে তা তালিকাভুক্ত করে। এটির শেয়ার এবং এটি ব্যবহার করা অ্যাপগুলি প্রথমে সরানো হয়।
pool-change-delete-warning = { $name }-এ প্রতিটি ফাইল, স্ন্যাপশট এবং ব্যাকআপ ভালোর জন্য মুছে ফেলা হয়৷ আপনার যা প্রয়োজন তা প্রথমে কপি করুন।
pool-change-delete-type = নিশ্চিত করতে { $name } টাইপ করুন
pool-change-delete-confirm = পুল মুছুন
pool-change-delete-done = { $name } মুছে ফেলা হয়েছে; আপনি সেগুলি মুছে না দেওয়া পর্যন্ত এর ডিস্কগুলি এখনও পঠনযোগ্য ডেটা ধরে রাখতে পারে
step-pool-add = ডিস্ক যোগ করা হচ্ছে...
step-pool-expand = সম্প্রসারণ শুরু হচ্ছে...
step-pool-mirror = ডিস্ক সংযুক্ত করা হচ্ছে...
step-pool-remove-device = ডিস্ক সরানো হচ্ছে...
step-pool-stop-apps = এর অ্যাপ্লিকেশানগুলি বন্ধ এবং সরানো হচ্ছে...
step-pool-remove-shares = এর শেয়ারগুলি সরানো হচ্ছে...
step-pool-destroy = পুল মুছে ফেলা হচ্ছে...
step-disk-erase = ডিস্ক মুছে ফেলা হচ্ছে...
plan-step-checking-disks = আপনি যে ডিস্কগুলি বেছে নিয়েছেন তা পরীক্ষা করুন
plan-step-pool-add = পুলে ডিস্ক যোগ করুন
plan-step-pool-expand = একটি ডিস্ক দ্বারা RAIDZ প্রশস্ত করুন; এটি পটভূমিতে শেষ হয়
plan-step-pool-mirror = ডিস্ক সংযুক্ত করুন; কপিটি পটভূমিতে শেষ হয়
plan-step-pool-remove-device = পুল থেকে ক্যাশে ডিস্কটি নিয়ে যান
plan-step-pool-stop-apps = এটি ব্যবহার করে এমন অ্যাপগুলি বন্ধ করুন এবং সরিয়ে দিন
plan-step-pool-remove-shares = এর শেয়ারগুলি সরান
plan-step-pool-destroy = পুল মুছুন
plan-step-disk-erase = পুরো ডিস্ক মুছে ফেলুন
plan-added = যোগ করে
plan-cache-safe = একটি ক্যাশে শুধুমাত্র কপি ধারণ করে: এটি হারানো কখনই ডেটা হারায় না।
plan-special-risk = এই বিশেষ vdev হারিয়ে পুরো পুল হারায়. এটি একটি আয়না, তাই এর একটি ডিস্ক নিরাপদে ব্যর্থ হতে পারে।
plan-no-redundancy = পুল কোন অনুলিপি রাখে না: এর যেকোনো ডিস্ক হারানো সবকিছু হারায়।
plan-expands = সম্প্রসারণের আগে লেখা ফাইলগুলি পুনঃলিখন না হওয়া পর্যন্ত তাদের পুরানো সমতা বিন্যাস রাখে।
plan-destroys = পুলের সবকিছু মুছে ফেলা হয়েছে।
plan-removes-shares = শেয়ারগুলি সরানো হয়েছে: { $shares }
plan-removes-apps = অ্যাপগুলি সরানো হয়েছে (এই পুলে তাদের ডেটা মুছে ফেলা হয়েছে): { $apps }
plan-removes-backups = এখানে রাখা ডিভাইস ব্যাকআপ মুছে ফেলা হয়েছে: { $dataset }
plan-removes-datasets = ডেটাসেট মুছে ফেলা হয়েছে: { $datasets }
plan-removes-snapshots = { $count ->
    [one]একটি স্ন্যাপশট মুছে ফেলা হয়েছে৷
   *[other]{ $count } স্ন্যাপশট মুছে ফেলা হয়েছে৷
}
plan-upgrade = পুরানো ডিস্কটি পুলে থাকে যতক্ষণ না নতুন একটি সম্পূর্ণ কপি ধারণ করে।
plan-removed-disks = পুল ছেড়ে দেয়

## Files

files-title = ফাইল
files-description = শেয়ারের ফাইলগুলি আপনি খুলতে পারেন, যেমন আপনার কম্পিউটারগুলি নেটওয়ার্কে সেগুলি দেখতে পায়৷
files-share = শেয়ার
files-location = অবস্থান
files-upload = আপলোড করুন
files-new-folder = নতুন ফোল্ডার
files-no-shares = এখনও খোলার জন্য কোন শেয়ার
files-no-shares-hint = একজন প্রশাসক আপনাকে শেয়ার পৃষ্ঠায় অ্যাক্সেস দেয়।
files-read-only = আপনি { $share } থেকে দেখতে এবং ডাউনলোড করতে পারেন, কিন্তু পরিবর্তন করতে পারবেন না৷
files-empty = এই ফোল্ডার খালি।
files-empty-writable = এই ফোল্ডারটি খালি। এখানে ফাইল ড্রপ বা আপলোড ব্যবহার করুন.
files-drop-hint = ফাইলগুলিকে এই ফোল্ডারে আপলোড করতে এখানে ড্রপ করুন৷
files-name = নাম
files-size = আকার
files-modified = পরিবর্তিত
files-select-all = সবকিছু নির্বাচন করুন
files-select = { $name } নির্বাচন করুন
files-selected = { $count ->
    [one]1টি নির্বাচিত৷
   *[other]{ $count } নির্বাচিত
}
files-download = ডাউনলোড করুন
files-rename = নাম পরিবর্তন করুন
files-move = সরান
files-delete = মুছুন
files-restore = পুনরুদ্ধার করুন
files-snapshots = আগের সংস্করণ
files-other-snapshot = আরেকবার
files-snapshots-title = { $share } এর আগের সংস্করণ
files-snapshots-hint = স্ন্যাপশট শেয়ারটি যেমন ছিল তেমনই রাখে। চারপাশে দেখতে একটি খুলুন এবং এটি থেকে ফাইল পুনরুদ্ধার করুন।
files-snapshots-none = এখনও কোন স্ন্যাপশট. স্ন্যাপশট পৃষ্ঠায় এই ভাগের ডেটাসেটের জন্য সেগুলি চালু করুন৷
files-in-snapshot = আপনি এই শেয়ারটিকে { $when } এ যেমনটি দেখছেন। এটি শুধুমাত্র পঠনযোগ্য; ফাইল নির্বাচন করুন এবং তাদের পুনরুদ্ধার করুন।
files-back-to-now = এখন ফিরে যান
files-snapshot-manual = হাতে নেওয়া: { $name }
files-uploads = আপলোড হচ্ছে
files-move-to = সরান
files-move-no-folders = এখানে কোনো ফোল্ডার নেই।
files-mkdir-title = নতুন ফোল্ডার
files-mkdir-confirm = তৈরি করুন
files-mkdir-done = ফোল্ডার তৈরি হয়েছে
files-rename-title = "{ $name }" পুনঃনামকরণ করুন
files-rename-confirm = নাম পরিবর্তন করুন
files-rename-done = নাম পরিবর্তন করা হয়েছে
files-move-title = { $count ->
    [one]"{ $name }" সরান
   *[other]{ $count } আইটেম সরান
}
files-move-confirm = এখানে সরান
files-move-done = { $count ->
    [one]সরানো হয়েছে
   *[other]{ $count } আইটেম সরানো হয়েছে৷
}
files-delete-title = { $count ->
    [one]"{ $name }" মুছবেন?
   *[other]{ $count } আইটেম মুছবেন?
}
files-delete-body = মুছে ফেলা ফাইল ভাল জন্য চলে গেছে.
files-delete-body-snapshots = এর স্ন্যাপশট রাখা অবস্থায় আপনি সেগুলিকে আগের সংস্করণ থেকে ফেরত পেতে পারেন৷
files-delete-confirm = মুছুন
files-delete-done = { $count ->
    [one]মুছে ফেলা হয়েছে
   *[other]{ $count } আইটেম মুছে ফেলা হয়েছে৷
}
files-restore-title = { $count ->
    [one]"{ $name }" পুনরুদ্ধার করবেন?
   *[other]{ $count } আইটেম পুনরুদ্ধার করবেন?
}
files-restore-body = সেগুলি { $when }-এ ছিল সেভাবে আবার কপি করা হয়েছে৷ এখন একই নামের ফাইল রাখা হয়; পুনরুদ্ধার করা অনুলিপি একটি নম্বর পায়।
files-restore-confirm = পুনরুদ্ধার করুন
files-restored = { $count ->
    [one]পুনরুদ্ধার করা হয়েছে
   *[other]{ $count } আইটেম পুনরুদ্ধার করা হয়েছে৷
}

## Maintenance

settings-maintenance = রক্ষণাবেক্ষণ
settings-logs = লগ
settings-logs-hint = সার্ভার কি লিখেছে, সর্বশেষ সর্বশেষ। কিছু কাজ না হলে দরকারী।
settings-logs-source = যা লগ
settings-logs-show = দেখান
settings-logs-refresh = রিফ্রেশ করুন
settings-logs-empty = কিছুই লগ করা.
settings-logs-problems = সতর্কতা এবং ত্রুটি
settings-logs-server = enzimOS সার্ভার
settings-logs-storage = পুল এবং ডিস্ক
settings-logs-shares = শেয়ার
settings-logs-network = নেটওয়ার্ক এবং VPN
settings-logs-apps = অ্যাপস
settings-logs-vms = ভার্চুয়াল মেশিন
settings-logs-updates = আপডেট
settings-restart = পুনরায় চালু করুন
settings-restart-hint = অ্যাপস এবং শেয়ারগুলি পরিষ্কারভাবে বন্ধ হয়ে যায় এবং নিজেরাই আবার শুরু করে।
settings-restart-button = পুনরায় চালু করুন
settings-restart-title = { $server } পুনরায় আরম্ভ করবেন?
settings-restart-done = পুনরায় চালু হচ্ছে; ড্যাশবোর্ড এক বা দুই মিনিটের মধ্যে ফিরে আসে
settings-shutdown = বন্ধ করুন
settings-shutdown-hint = সার্ভার বন্ধ করে দেয়। এটির পাওয়ার বোতাম দিয়ে আবার শুরু করুন।
settings-shutdown-button = বন্ধ করুন
settings-shutdown-title = শাট ডাউন { $server }?
settings-shutdown-done = বন্ধ হচ্ছে
step-power-restart = রিস্টার্ট হচ্ছে...
step-power-shutdown = বন্ধ করা হচ্ছে...
plan-step-power-restart = কয়েক সেকেন্ডের মধ্যে পুনরায় চালু করুন
plan-step-power-shutdown = কয়েক সেকেন্ডের মধ্যে বন্ধ করুন
plan-power-restart = সার্ভার ফিরে না আসা পর্যন্ত শেয়ার এবং অ্যাপগুলি অনুপলব্ধ থাকে, সাধারণত এক বা দুই মিনিটের মধ্যে৷
plan-power-shutdown = শেয়ার, অ্যাপ এবং ব্যাকআপ বন্ধ হয়ে যায় যতক্ষণ না কেউ তার পাওয়ার বোতাম দিয়ে সার্ভারটিকে আবার চালু করে।
plan-power-apps-restart = এই অ্যাপগুলি থামে এবং আবার শুরু করে: { $apps }
plan-power-apps-shutdown = এই অ্যাপগুলি বন্ধ: { $apps }

## Notification agents

alerts-title = বিজ্ঞপ্তি
alerts-description = যেখানে সার্ভার আপনাকে এই ড্যাশবোর্ড এবং আপনার পেয়ার করা কম্পিউটারগুলি ছাড়াও ডিস্ক, পুল, আপডেট এবং অ্যাপগুলি ব্যর্থ হওয়ার বিষয়ে বলে৷
alerts-add = একটি বিজ্ঞপ্তি পরিষেবা যোগ করুন
alerts-unavailable = বিজ্ঞপ্তি পরিষেবাগুলি লোড করা যাবে না৷
alerts-none = শুধুমাত্র এই ড্যাশবোর্ড এবং পেয়ার করা কম্পিউটারগুলিকে বলা হয়
alerts-none-hint = ইমেল, একটি ফোন অ্যাপ যেমন ntfy বা Pushover, অথবা একটি চ্যাট যোগ করুন যাতে আপনি বাড়ি থেকে দূরে সমস্যার কথা শুনতে পারেন।
alerts-test = পরীক্ষা
alerts-test-sent = { $name } এর মাধ্যমে পরীক্ষা পাঠানো হয়েছে
alerts-test-failed = { $name } পরীক্ষা পাঠাতে পারেনি
alerts-saved = { $name } সংরক্ষিত
alerts-removed = { $name } সরানো হয়েছে
alerts-remove = সরান
alerts-save = সংরক্ষণ করুন
alerts-save-test = সংরক্ষণ করুন এবং একটি পরীক্ষা পাঠান
alerts-failing = ব্যর্থ হচ্ছে
alerts-off = বন্ধ
alerts-last-failed = শেষ পাঠানো ব্যর্থ হয়েছে: { $error }
alerts-kind = সেবা
alerts-name = নাম
alerts-optional = (ঐচ্ছিক)
alerts-secret-kept = সংরক্ষিত; এটা রাখার জন্য খালি ছেড়ে দিন
alerts-min-level = স্তর
alerts-level-info = সবকিছু
alerts-level-success = সবকিছু
alerts-level-warning = সতর্কতা এবং ত্রুটি
alerts-level-error = শুধুমাত্র ত্রুটি
alerts-events = আমাকে পাঠাও
alerts-enabled = বিজ্ঞপ্তি পাঠান
alerts-summary = দৈনিক সারসংক্ষেপ
alerts-summary-hint = পুল, ডিস্ক, অ্যাপস এবং দিনের সতর্কতা, দিনে একবার, যে পরিষেবাগুলিতে দৈনিক সারাংশ টিক দেওয়া আছে।
alerts-summary-never = কখনই না
alerts-summary-saved = দৈনিক সারাংশ { $hour } এ
alerts-summary-off-saved = কোন দৈনিক সারাংশ
alerts-kind-smtp = ইমেইল
alerts-kind-ntfy = ntfy
alerts-kind-gotify = Gotify
alerts-kind-pushover = পুশওভার
alerts-kind-discord = বিরোধ
alerts-kind-telegram = টেলিগ্রাম
alerts-kind-slack = স্ল্যাক
alerts-kind-webhook = ওয়েবহুক
alerts-kind-smtp-hint = আপনার মেল প্রদানকারীর SMTP সার্ভারের মাধ্যমে ইমেল পাঠায়। আপনার সাধারণ পাসওয়ার্ডের পরিবর্তে বেশিরভাগেরই একটি অ্যাপ পাসওয়ার্ড প্রয়োজন।
alerts-kind-ntfy-hint = আপনার ফোনে ntfy অ্যাপে ঠেলে দেয়। একটি বিষয়ের নাম বাছুন যা কেউ অনুমান করবে না, বা একটি টোকেন সহ আপনার নিজস্ব ntfy সার্ভার ব্যবহার করুন৷
alerts-kind-gotify-hint = আপনার নিজস্ব Gotify সার্ভারে ঠেলে দেয়। সেখানে একটি অ্যাপ্লিকেশন তৈরি করুন এবং এর টোকেন পেস্ট করুন।
alerts-kind-pushover-hint = পুশওভার অ্যাপে ঠেলে দেয়। আপনার ব্যবহারকারী কী pushover.net এ রয়েছে; টোকেনের জন্য সেখানে একটি অ্যাপ্লিকেশন তৈরি করুন।
alerts-kind-discord-hint = একটি ডিসকর্ড চ্যানেলে পোস্ট। চ্যানেলের সেটিংসে, একটি ওয়েবহুক তৈরি করুন এবং এর ঠিকানা পেস্ট করুন৷
alerts-kind-telegram-hint = একটি টেলিগ্রাম বট থেকে পাঠায়। @BotFather দিয়ে একটি তৈরি করুন, এটিকে একটি বার্তা পাঠান, তারপর এটির টোকেন এবং আপনার চ্যাট ID পেস্ট করুন৷
alerts-kind-slack-hint = একটি ইনকামিং ওয়েবহুকের মাধ্যমে একটি স্ল্যাক চ্যানেলে পোস্ট করুন৷
alerts-kind-webhook-hint = পোস্ট JSON (সার্ভার, ঘটনা, স্তর, শিরোনাম, বডি, সময়) যেকোনো ঠিকানায়। গোপনীয়তার সাথে, প্রতিটি অনুরোধে একটি X-এনজিমোস-স্বাক্ষর HMAC-SHA256 শিরোনাম থাকে।
alerts-field-host = SMTP সার্ভার
alerts-field-port = বন্দর
alerts-field-security = এনক্রিপশন
alerts-field-user = ব্যবহারকারীর নাম
alerts-field-password = পাসওয়ার্ড
alerts-field-from = থেকে
alerts-field-to = প্রতি (কয়েকটি কমা দ্বারা পৃথক করা হয়েছে)
alerts-field-server = সার্ভার
alerts-field-topic = বিষয়
alerts-field-token = টোকেন
alerts-field-chat = চ্যাট ID
alerts-field-url = ঠিকানা
alerts-field-secret = সাইনিং সিক্রেট
alerts-security-starttls = STARTTLS (পোর্ট 587)
alerts-security-tls = TLS (পোর্ট 465)
alerts-security-none = কোনটিই নয় (কেবল স্থানীয় রিলে)
alerts-event-disks = ডিস্ক স্বাস্থ্য
alerts-event-temperature = ডিস্ক তাপমাত্রা
alerts-event-smart = স্মার্ট পরীক্ষা
alerts-event-burn-in = ডিস্ক বার্ন ইন
alerts-event-pools = পুল স্বাস্থ্য
alerts-event-checks = স্ক্রাব এবং প্যারিটি চেক
alerts-event-power = ইউপিএস এবং পাওয়ার
alerts-event-network = নেটওয়ার্ক এবং VPN
alerts-event-apps = অ্যাপস
alerts-event-automation = অটোমেশন
alerts-event-replication = প্রতিলিপি
alerts-event-vms = ভার্চুয়াল মেশিন
alerts-event-updates = আপডেট
alerts-event-backups = ব্যাকআপ
alerts-event-devices = পেয়ার করা কম্পিউটার
alerts-event-system = অন্যান্য
alerts-event-summary = দৈনিক সারসংক্ষেপ

## Logs, diagnostics, disk checks and burn-in

settings-logs-since = থেকে
settings-logs-since-hour = শেষ ঘন্টা
settings-logs-since-day = শেষ দিন
settings-logs-since-boot = সার্ভার শুরু হওয়ার পর থেকে
settings-logs-since-week = গত সপ্তাহে
settings-logs-since-all = সব কিছু রাখা হয়েছে
settings-logs-search = অনুসন্ধান করুন
settings-logs-search-hint = শব্দ খুঁজতে
settings-logs-save = ফাইল হিসাবে সংরক্ষণ করুন
settings-diagnostics = ডায়াগনস্টিকস
settings-diagnostics-hint = আপনাকে সাহায্যকারী কারো সাথে শেয়ার করার জন্য একটি ফাইল: লগ, স্টোরেজ, ডিস্ক রিপোর্ট এবং সংস্করণ। নাম, অ্যাকাউন্ট, সিরিয়াল নম্বর এবং ঠিকানা মুছে ফেলা হয়।
settings-diagnostics-download = ডাউনলোড করুন
disk-checks-title = ডিস্ক চেক
disk-checks-description = ডিস্কগুলি কাজ করার সময় নিজেদের পরীক্ষা করে, এবং যখন তারা খুব গরম হয় তখন সার্ভার সতর্ক করে।
disk-checks-unavailable = ডিস্ক চেক লোড করা যাবে না
disk-checks-short = দ্রুত স্ব-পরীক্ষা
disk-checks-short-hint = প্রতি ডিস্কে প্রায় দুই মিনিট; ডিস্কের ইলেকট্রনিক্স এবং এর পৃষ্ঠের নমুনা পরীক্ষা করে।
disk-checks-long = সম্পূর্ণ স্ব-পরীক্ষা
disk-checks-long-hint = পুরো ডিস্ক পড়ে; বড় ডিস্কে ঘন্টা। এটি ব্যাকগ্রাউন্ডে চলে এবং ডিস্ককে একটু ধীর করে দেয়।
disk-checks-temperatures = ডিস্ক (°C) এ পৌঁছালে সতর্ক করুন
disk-checks-hdd-warning = হার্ড ডিস্ক: উষ্ণ
disk-checks-hdd-critical = হার্ড ডিস্ক: খুব গরম
disk-checks-ssd-warning = SSD: উষ্ণ
disk-checks-ssd-critical = SSD: খুব গরম
disk-checks-save = সংরক্ষণ করুন
disk-checks-saved = ডিস্ক চেক সংরক্ষিত
disk-checks-not-saved = ডিস্ক চেক সংরক্ষণ করা হয়নি
disk-smart-none = এই ডিস্ক কোন SMART ডেটা রিপোর্ট করে না
disk-smart-none-hint = USB ঘের এবং ভার্চুয়াল ডিস্ক প্রায়ই এটি লুকিয়ে রাখে। তার স্বাস্থ্য দেখা যায় না।
disk-temperature = তাপমাত্রা
disk-hours = চালিত
disk-hours-value = { $hours } ঘন্টা
disk-years = { $years } বছর
disk-health = স্বাস্থ্য
disk-test-short = একটি দ্রুত পরীক্ষা চালান
disk-test-long = একটি সম্পূর্ণ পরীক্ষা চালান
disk-test-unsupported = এই ডিস্কটি স্ব-পরীক্ষা চালাতে পারে না।
disk-test-running = একটি স্ব-পরীক্ষা চলছে: { $remaining }% বাকি
disk-test-started-short = দ্রুত স্ব-পরীক্ষা শুরু হয়
disk-test-started-long = সম্পূর্ণ স্ব-পরীক্ষা শুরু হয়েছে
disk-test-minutes = ডিস্কটি { $minutes } মিনিট সময় লাগবে বলে আশা করে৷
disk-tests = স্ব-পরীক্ষা
disk-tests-none = এখনো কোনো স্ব-পরীক্ষা রেকর্ড করা হয়নি।
disk-test-kind = পরীক্ষা
disk-test-result = ফলাফল
disk-test-at = কখন
disk-test-hours = { $hours } ঘন্টায়
disk-attributes = { $count ->
    [one]1 SMART বৈশিষ্ট্য
   *[other]{ $count } স্মার্ট বৈশিষ্ট্য
}
disk-attribute = বৈশিষ্ট্য
disk-attribute-value = মান
disk-attribute-worst = সবচেয়ে খারাপ
disk-attribute-threshold = থ্রেশহোল্ড
disk-attribute-raw = কাঁচা
burn-in = বার্ন-ইন
burn-in-why = ডেটা দিয়ে বিশ্বাস করার আগে এই ডিস্কটি পরীক্ষা করুন
burn-in-why-hint = একটি নতুন বা সেকেন্ড-হ্যান্ড ডিস্ক যা ব্যর্থ হয় তার প্রথম সপ্তাহে প্রায়শই এটি করে। একটি বার্ন ইন এখন যে খুঁজে পায়.
burn-in-start = জ্বলুন…
burn-in-again = আবার জ্বালানো...
burn-in-title = { $model } এ বার্ন
burn-in-explain = সার্ভার পুরো ডিস্কটি লিখে এবং পড়ে, তারপর ডিস্কটি তার সম্পূর্ণ স্ব-পরীক্ষা চালায়। পরিধান দেখায় যে কাউন্টার আগে এবং পরে তুলনা করা হয়. আপনি ইতিমধ্যে সার্ভার ব্যবহার করতে পারেন; এই ডিস্কটি শেষ না হওয়া পর্যন্ত একটি পুলে যোগ দিতে পারে না।
burn-in-mode = পরীক্ষা
burn-in-mode-write = লিখুন এবং পরীক্ষা করুন (ডিস্ক মুছে দেয়)
burn-in-mode-read = শুধুমাত্র পঠন (এতে যা আছে তা রাখে)
burn-in-mode-write-hint = পুরো ডিস্কে চারটি প্যাটার্ন: এখানে প্রায় { $hours } ঘন্টা, এছাড়াও স্ব-পরীক্ষা। নতুন ডিস্কের জন্য পুঙ্খানুপুঙ্খ পরীক্ষা.
burn-in-mode-read-hint = প্রতিটি ব্লক একবার পড়ে: প্রায় { $hours } ঘন্টা, প্লাস স্ব-পরীক্ষা। অপাঠ্য এলাকা খুঁজে বের করে কিন্তু দুর্বল নয়।
burn-in-confirm-write = মুছে দিন এবং বার্ন করুন
burn-in-confirm-read = শুরু করুন
burn-in-started-toast = বার্ন-ইন শুরু হয়েছে; এটি শেষ হলে আপনাকে বলা হবে
burn-in-phase-badblocks = প্রতিটি ব্লক পরীক্ষা করা হচ্ছে
burn-in-phase-smart = ডিস্কের সম্পূর্ণ স্ব-পরীক্ষার জন্য অপেক্ষা করা হচ্ছে
burn-in-phase-done = শেষ হচ্ছে
burn-in-started = শুরু হয়েছে { $when } · { $mode }
burn-in-stop = থামুন
burn-in-stop-title = বার্ন-ইন বন্ধ?
burn-in-stopped-toast = বার্ন-ইন বন্ধ
burn-in-result-passed = বার্ন-ইন পাস
burn-in-result-failed = বার্ন-ইন ব্যর্থ হয়েছে
burn-in-result-stopped = শেষ হওয়ার আগেই বার্ন-ইন বন্ধ হয়ে গেল
burn-in-badge-passed = বার্ন-ইন পাস
burn-in-badge-failed = ব্যর্থ বার্ন ইন
burn-in-badge-stopped = বন্ধ
burn-in-badge-running = বার্ন-ইন { $percent }%
burn-in-counter = কাউন্টার
burn-in-before = আগে
burn-in-after = পরে
burn-in-bad-blocks = খারাপ ব্লক পাওয়া গেছে
burn-in-counter-reallocated = প্রতিস্থাপিত সেক্টর
burn-in-counter-pending = অস্থির সেক্টর
burn-in-counter-uncorrectable = অপঠিত সেক্টর
burn-in-counter-crcErrors = তারের ত্রুটি
burn-in-counter-mediaErrors = মিডিয়া ত্রুটি
burn-in-smart-test = সম্পূর্ণ স্ব-পরীক্ষা
burn-in-smart-passed = পাস করেছে
burn-in-smart-failed = ব্যর্থ
burn-in-smart-unavailable = অনুপলব্ধ
step-smart-test = স্ব-পরীক্ষা শুরু হচ্ছে...
step-burn-in-start = বার্ন-ইন শুরু হচ্ছে...
step-burn-in-stop = বার্ন-ইন বন্ধ করা হচ্ছে...
plan-step-smart-test = স্ব-পরীক্ষা শুরু করুন
plan-step-burn-in-start = ব্যাকগ্রাউন্ডে বার্ন-ইন শুরু করুন
plan-step-burn-in-stop = বার্ন-ইন বন্ধ করুন
plan-burn-in-estimate = প্রায় { $hours } ঘন্টা
plan-takes = নেয়
alerts-change = পরিবর্তন করুন { $name }
alerts-remove-title = { $name } সরান?
alerts-remove-body = সার্ভার সেখানে বিজ্ঞপ্তি পাঠানো বন্ধ করে দেয়। এর সেটিংস এবং গোপনীয়তা মুছে ফেলা হয়।
alerts-needs-fields = ঐচ্ছিক নয় এমন ক্ষেত্রগুলি পূরণ করুন৷
alerts-needs-event = পাঠাতে অন্তত একটি জিনিস টিক করুন.
alerts-summary-needs-service = প্রথমে একটি পরিষেবা যোগ করুন
alerts-allow-lan = স্থানীয় নেটওয়ার্কের অনুমতি দিন
alerts-allow-lan-warning = স্ব-হোস্টেড ntfy, Gotify, ওয়েবহুক বা মেল রিলেগুলির জন্য ব্যক্তিগত LAN ঠিকানায় (RFC1918 / ULA) বিতরণের অনুমতি দেয়। লুপব্যাক এবং লিঙ্ক-স্থানীয় ঠিকানাগুলি অবরুদ্ধ থাকে।
settings-maintenance-description = লগ, ব্যাকআপ, রিস্টার্ট এবং শাট ডাউন।
disk-checks-hdd = হার্ড ডিস্ক
disk-checks-ssd = SSDs
disk-checks-temperature-hint = উষ্ণ সতর্কতা; খুব গরম একটি ত্রুটি।
disk-checks-warm = উষ্ণ
disk-checks-hot = খুব গরম
disk-checks-invalid = উষ্ণ অবশ্যই খুব গরমের নিচে, 25 থেকে 95 ডিগ্রি সেলসিয়াসের মধ্যে হতে হবে।
disk-test-quick = দ্রুত
disk-test-full = পূর্ণ
disk-test-passed = পাস করেছে
disk-test-just-now = এইমাত্র
disk-test-hours-ago = { $hours ->
    [one]এক ঘণ্টা আগে
   *[other]{ $hours } ঘন্টা আগে
}
disk-test-days-ago = { $days } দিন আগে


## Power: UPS, power button, disk spin-down
power-title = পাওয়ার
power-description = পাওয়ার ব্যর্থ হলে কী হয়, পাওয়ার বোতামটি কী করে এবং নিষ্ক্রিয় হার্ড ড্রাইভ বিশ্রামে থাকলে কী হয়৷
power-unavailable = পাওয়ার সেটিংস অনুপলব্ধ৷
power-ups = UPS
power-ups-off-hint = একটি ইউপিএস সার্ভারটিকে ছোট পাওয়ার কাটের মাধ্যমে সচল রাখে এবং এর ব্যাটারি শেষ হওয়ার আগে এটিকে পরিষ্কারভাবে বন্ধ করতে দেয়।
power-ups-unreachable = সার্ভার UPS এ পৌঁছাতে পারে না
power-ups-state-mains = মেইন পাওয়ার অন
power-ups-state-battery = ব্যাটারিতে
power-ups-state-low = ব্যাটারি কম
power-ups-state-unknown = রাজ্য অজানা
power-ups-charge = { $n }% চার্জ করা হয়েছে
power-ups-runtime = ব্যাটারিতে প্রায় { $n } মিনিট
power-ups-badge-mains = মেইনস
power-ups-badge-battery = ব্যাটারিতে
power-ups-badge-low = ব্যাটারি কম
power-ups-badge-unknown = অজানা
power-ups-badge-unreachable = নাগাল পাওয়া যায় না
power-ups-shutting-down = বন্ধ হচ্ছে
power-ups-replace = ব্যাটারি প্রতিস্থাপন করুন
power-ups-set-up = সেট আপ...
power-ups-change = পরিবর্তন...
power-ups-title = UPS
power-ups-connection = সার্ভার কিভাবে UPS পড়ে
power-ups-mode-off = UPS নেই
power-ups-mode-usb = USB তারের
power-ups-mode-network = নেটওয়ার্কের উপর
power-ups-mode-off-hint = সার্ভার একটি UPS দেখে না।
power-ups-mode-usb-hint = UPS এর USB তারের এই সার্ভারে প্লাগ করা আছে। বেশিরভাগ APC, CyberPower এবং Eaton মডেল কাজ করে।
power-ups-mode-network-hint = অন্য একটি মেশিন (একটি NAS, একটি রাউটার বা অন্য সার্ভার) UPS এর সাথে সংযুক্ত এবং এটি NUT এর সাথে শেয়ার করে।
power-ups-host = ইউপিএস শেয়ারিং মেশিন
power-ups-port = বন্দর
power-ups-name = সেই মেশিনে ইউপিএস নাম
power-ups-name-hint = প্রায়শই "আপস"। অন্য মেশিনের সেটিংস এটি দেখায়।
power-ups-user = ব্যবহারকারী
power-ups-password = পাসওয়ার্ড
power-ups-rules = ব্যাটারি বন্ধ করুন
power-ups-rules-hint = এইগুলির মধ্যে যেকোনটি পৌঁছানোর সাথে সাথে সার্ভারটি পরিষ্কারভাবে বন্ধ হয়ে যায়। অ্যাপস এবং শেয়ার প্রথমে বন্ধ করুন।
power-ups-rule-charge = ব্যাটারি কমে গেলে
power-ups-rule-runtime = যখন ব্যাটারি এই দীর্ঘ বাকি আছে
power-ups-rule-after = জন্য ব্যাটারি চালানোর পর
power-ups-rule-off = কখনই না
power-ups-no-rule = কোন নিয়ম ছাড়াই, সার্ভারটি চলতে থাকে যতক্ষণ না ইউপিএস নিজেই পাওয়ার কেটে দেয়।
power-ups-computers = একই ইউপিএসে কম্পিউটার
power-ups-computers-hint = এই জোড়া কম্পিউটারগুলিকে সার্ভারের একটু আগে বন্ধ করতে বলা হয়। একটি ল্যাপটপ তার নিজস্ব ব্যাটারিতে চলমান থাকে।
power-ups-computers-none = এখনও কোন জোড়া কম্পিউটার নেই.
power-ups-share = নেটওয়ার্কে এই UPS শেয়ার করুন
power-ups-share-hint = একই ইউপিএস-এর অন্যান্য মেশিনগুলি এটি দেখতে এবং সময়মতো বন্ধ করতে পারে (NUT, পোর্ট 3493)।
power-ups-share-server = সার্ভার
power-ups-share-ups = ইউপিএস নাম
power-ups-share-after-save = আপনি সংরক্ষণ করার পরে ঠিকানা এবং পাসওয়ার্ড এখানে প্রদর্শিত হবে।
power-ups-save = সংরক্ষণ করুন
power-ups-saved = UPS সেটিংস সংরক্ষিত
power-ups-turned-off = সার্ভার আর ইউপিএস দেখে না
power-button = পাওয়ার বোতাম
power-button-hint = কি একটি সংক্ষিপ্ত প্রেস করে. এটিকে ধরে রাখলে সর্বদা সার্ভার বন্ধ হয়ে যায়।
power-button-poweroff = বন্ধ করুন
power-button-reboot = পুনরায় চালু করুন
power-button-ignore = কিছুই না
power-spin-down = নিষ্ক্রিয় হার্ড ড্রাইভ স্পিন ডাউন
power-spin-down-hint = যে হার্ড ড্রাইভগুলি বাকি থাকে সেগুলি কম শক্তি ব্যবহার করে এবং কুলার চালায়। বিশ্রামের পরে প্রথম ফাইলটি কয়েক সেকেন্ড সময় নেয়।
power-spin-down-none = স্পিন ডাউন করার জন্য কোন হার্ড ড্রাইভ নেই; SSD-এর বিশ্রামের প্রয়োজন নেই।
power-spin-never = কখনই না
power-minutes = { $n } মিনিট
power-hours = { $n ->
    [one]1 ঘন্টা
   *[other]{ $n } ঘন্টা
}
power-disk-default = ডিফল্ট ({ $time })
power-disk-spin-down = { $disk } এর জন্য স্পিন-ডাউন
power-disk-asleep = বিশ্রাম
power-disk-refused = এই ড্রাইভ একটি স্পিন-ডাউন টাইমার গ্রহণ করে না
power-save = পাওয়ার সেটিংস সংরক্ষণ করুন
power-saved = পাওয়ার সেটিংস সংরক্ষিত
power-not-saved = পাওয়ার সেটিংস সংরক্ষণ করা হয়নি
disk-asleep = বিশ্রাম

## Settings backup
config-backup = সেটিংস ব্যাকআপ
config-backup-hint = একটি এনক্রিপ্ট করা ফাইলে অ্যাকাউন্ট, শেয়ার, পুল, অ্যাপস এবং বিজ্ঞপ্তিগুলি সংরক্ষণ করে, তাই একটি নতুন সিস্টেম ডিস্ক একইভাবে সেট আপ করা যেতে পারে। পুলের ফাইল অন্তর্ভুক্ত করা হয় না.
config-backup-download = ডাউনলোড করুন...
config-backup-title = একটি সেটিংস ব্যাকআপ ডাউনলোড করুন
config-backup-intro = ফাইলটি এনক্রিপ্ট করতে একটি পাসফ্রেজ বেছে নিন। আপনার এটি পুনরুদ্ধার করতে হবে; কেউ আপনার জন্য এটা পুনরুদ্ধার করতে পারবেন না.
config-backup-passphrase = পাসফ্রেজ
config-backup-passphrase-hint = কমপক্ষে 12টি অক্ষর। কিছু সম্পর্কহীন শব্দ ভাল কাজ করে।
config-backup-confirm = আবার পাসফ্রেজ
config-backup-password = আপনার বর্তমান পাসওয়ার্ড
config-backup-short = কমপক্ষে 12টি অক্ষর ব্যবহার করুন।
config-backup-differ = পাসফ্রেজ মেলে না।
config-backup-done = সেটিংস ব্যাকআপ ডাউনলোড করা হয়েছে৷
config-backup-done-hint = পাসফ্রেজ সহ এই সার্ভার ছাড়া অন্য কোথাও এটি রাখুন।

## Restore at setup
setup-restore-question = একটি পুরানো সিস্টেম ডিস্ক থেকে সরানো?
setup-restore = একটি সেটিংস ব্যাকআপ পুনরুদ্ধার করুন
setup-restore-again = আবার ব্যাকআপ পুনরুদ্ধার করুন
setup-restore-discard = অসমাপ্ত পুনরুদ্ধার বাতিল করুন
setup-restore-discarded = অসমাপ্ত পুনরুদ্ধার বাতিল করা হয়. এর পুল থাকে; আপনি তাদের আবার সেট আপ না হওয়া পর্যন্ত এর শেয়ার বন্ধ থাকে। এখন সার্ভার সেট আপ করুন.
restore-title = একটি সেটিংস ব্যাকআপ পুনরুদ্ধার করুন
restore-intro = এই সার্ভারটি যেভাবে ছিল সেভাবে সেট আপ করুন: অ্যাকাউন্ট, শেয়ার, পুল, অ্যাপস এবং বিজ্ঞপ্তিগুলি ফাইল থেকে ফিরে আসে৷
restore-file = সেটিংস ব্যাকআপ ফাইল
restore-pick-file = ব্যাকআপ ফাইল নির্বাচন করুন.
restore-passphrase = ব্যাকআপ পাসফ্রেজ
restore-read = ব্যাকআপ পড়ুন
restore-reading = পড়া হচ্ছে...
restore-new-instead = পরিবর্তে নতুন করে শুরু করুন
restore-check-title = এই ব্যাকআপ পুনরুদ্ধার করবেন?
restore-check-intro = { $server }, { $date } এ সংরক্ষিত।
restore-accounts = হিসাব
restore-admin = { $name } (প্রশাসক)
restore-pools = পুল
restore-shares = শেয়ার
restore-apps = অ্যাপস
restore-notifications = বিজ্ঞপ্তি
restore-ups = UPS
restore-none = কিছু নয়
restore-apply = পুনরুদ্ধার করুন
restore-restoring = পুনরুদ্ধার করা হচ্ছে...
restore-done-title = সেটিংস পুনরুদ্ধার করা হয়েছে৷
restore-done-intro = আপনার অ্যাকাউন্টের পুরানো পাসওয়ার্ড দিয়ে সাইন ইন করুন।
restore-apps-starting = { $apps } (শুরু হচ্ছে, এতে কয়েক মিনিট সময় লাগতে পারে)
restore-needs-attention = আপনার মনোযোগ প্রয়োজন
restore-pair-again = পেয়ার করা কম্পিউটার এবং লিঙ্ক করা সার্ভারগুলিকে আবার পেয়ার করতে হবে।
restore-sign-in = সাইন ইন করুন
restore-back = পিছনে
restore-choose = ফাইল বেছে নিন...
restore-no-file = কোনো ফাইল বেছে নেওয়া হয়নি
power-drives = { $n ->
    [one]1 হার্ড ড্রাইভ
   *[other]{ $n } হার্ড ড্রাইভ
}
power-drives-own = { $n } এর সাথে{ $n ->
    [one]তার নিজস্ব সেটিং
   *[other]তাদের নিজস্ব সেটিংস
}
power-drives-resting = { $n } এখন বিশ্রাম নিচ্ছেন
power-disk-pool = পুল { $pool }
power-ups-show = পাসওয়ার্ড দেখান
power-ups-hide = পাসওয়ার্ড লুকান
power-ups-copy = পাসওয়ার্ড কপি করুন
power-ups-copied = পাসওয়ার্ড কপি করা হয়েছে
restore-connect-first = আপনি শুরু করার আগে আপনার পুলগুলির ডিস্কগুলিকে সংযুক্ত করুন: যে পুলগুলির ডিস্কগুলি সংযুক্ত নয় সেগুলি তাদের শেয়ার সহ বাদ দেওয়া হয়৷
restore-pool-found = ডিস্ক পাওয়া গেছে
restore-pool-missing = ডিস্ক সংযুক্ত নয়
restore-pool-array = সেটআপের পরে আবার গ্রহণ করুন
restore-pool-restored = restored
restore-pool-skipped = পুনরুদ্ধার করা হয়নি
restore-disks-missing = { $pools } এর ডিস্কগুলি সংযুক্ত নয়৷
restore-disks-missing-hint = সেগুলিকে সংযুক্ত করুন এবং ব্যাকআপটি আবার পড়ুন, অথবা সেগুলি ছাড়াই পুনরুদ্ধার করুন এবং পরে আমদানি থেকে আমদানি করুন৷
restore-pool-not-connected = পুল { $pool } পুনরুদ্ধার করা হয়নি কারণ এর ডিস্কগুলি সংযুক্ত নয়৷ তাদের সংযুক্ত করুন, তারপর আমদানি থেকে এটি যোগ করুন।
restore-array-again = অ্যারে { $pool } ফিরে আসে যখন আপনি এটিকে আবার আমদানি থেকে গ্রহণ করেন।
restore-pool-failed = পুল { $pool } আমদানি করা যায়নি ({ $why })।
config-backup-done-file = { $file } হিসাবে সংরক্ষিত।
burn-in-badge-incomplete = বার্ন-ইন অসম্পূর্ণ
burn-in-result-incomplete = বার্ন-ইন অসম্পূর্ণ
restore-pool-other-system = অন্য সিস্টেম দ্বারা ব্যবহৃত
restore-pool-imported = ইতিমধ্যে এখানে
restore-pool-conflict = নাম ইতিমধ্যেই ব্যবহার করা হচ্ছে
restore-pool-conflict-notice = একই নামের একটি ভিন্ন পুল সংযুক্ত ({ $pools })। এটি সংযোগ বিচ্ছিন্ন করুন, তারপর আবার ব্যাকআপ পড়ুন।
restore-pool-not-approved = পুল { $pool } আমদানি করা হয়নি কারণ এটি নির্বাচন করা হয়নি৷ আপনি আমদানি থেকে পরে এটি যোগ করতে পারেন.
restore-approve-title = পুল শেষ অন্য সিস্টেম দ্বারা ব্যবহৃত
restore-approve-hint = এই পুলগুলি আমদানি করার আগে নিশ্চিত করুন যে অন্য সিস্টেমটি বন্ধ রয়েছে৷ আপনি যদি নিশ্চিত না হন তবে আপনি সেগুলি পরে আমদানি করতে পারেন৷
restore-approve-pool = আমদানি করুন { $pool }

## Network
net-title = নেটওয়ার্ক
net-description = সার্ভারের নাম, হোম নেটওয়ার্কের সাথে এর সংযোগ এবং আপনি কীভাবে এটি অন্য কোথাও থেকে পৌঁছাবেন।
net-unavailable = নেটওয়ার্ক সেটিংস অনুপলব্ধ
net-name-title = নাম
net-name-hint = হোম নেটওয়ার্কের কম্পিউটারগুলি এটিকে { $host } হিসাবে পৌঁছায়।
net-rename = নাম পরিবর্তন করুন...
net-rename-title = সার্ভারের নাম পরিবর্তন করুন
net-rename-name = নতুন নাম
net-rename-hint = ছোট হাতের অক্ষর, অঙ্ক এবং হাইফেন, যেমন "অ্যাটিক"।
net-rename-effect-address = ড্যাশবোর্ড নতুন নামে চলে যায়; আপনি সেখানে আবার সাইন ইন করুন।
net-rename-effect-certificate = সার্ভার একটি নতুন শংসাপত্র পায়. যে ব্রাউজারগুলি পুরানোটিকে বিশ্বাস করে তাদের নতুনটির প্রয়োজন, পরবর্তী স্ক্রিনে দেওয়া হয়৷
net-rename-effect-devices = পেয়ার করা কম্পিউটার যেগুলি স্বয়ংক্রিয়ভাবে সুইচ ওভারে রয়েছে; বন্ধ আছে যেগুলি আবার জোড়া করা আবশ্যক.
net-renamed-title = সার্ভার এখন { $name }
net-renamed-body = { $host } এ ড্যাশবোর্ড খুলুন। পেয়ার করা কম্পিউটারের কথা বলা হয়েছে।
net-renamed-ca = যদি আপনার ব্রাউজার পুরানো শংসাপত্রকে বিশ্বাস করে, নতুনটি ডাউনলোড করুন এবং একইভাবে বিশ্বাস করুন৷
net-renamed-download = নতুন সার্টিফিকেট ডাউনলোড করুন
net-renamed-open = খুলুন { $host }
net-interfaces = সংযোগ
net-interfaces-hint = কিভাবে সার্ভার আপনার হোম নেটওয়ার্কে প্লাগ করা হয়. একটি পরিবর্তনের পরে আপনার কাছে এটি রাখার জন্য দুই মিনিট আছে, অথবা এটি পূর্বাবস্থায় ফেরানো হয়েছে৷
net-primary = প্রধান সংযোগ
net-settings = সেটিংস...
net-remove = সরান...
net-remove-title = { $name } সরান?
net-kind-ethernet = তারযুক্ত
net-kind-wifi = Wi-Fi
net-kind-bond = বন্ড
net-kind-bridge = সেতু
net-kind-vlan = VLAN
net-kind-wireguard = ওয়্যারগার্ড
net-state-connected = সংযুক্ত
net-state-connecting = সংযোগ করা হচ্ছে
net-state-disconnected = সংযুক্ত নয়
net-state-unavailable = তারের নেই
net-state-unmanaged = অন্যত্র পরিচালিত হয়
net-gbps = { $n } Gb/s
net-mbps = { $n } Mb/s
net-port-of = { $name } এর অংশ
net-ports = পোর্ট { $ports }
net-vlan-on = VLAN { $id } { $parent } এ
net-auto = স্বয়ংক্রিয়
net-fixed = স্থির
net-off = বন্ধ
net-address = ঠিকানা
net-address-hint = এর উপসর্গ সহ, যেমন 192.168.1.20/24।
net-gateway = গেটওয়ে
net-dns = DNS সার্ভার
net-dns-override = DNS সার্ভার (ঐচ্ছিক)
net-dns-hint = কমা দ্বারা পৃথক করা হয়েছে। খালি: রাউটারের।
net-auto-hint = রাউটার ঠিকানা দেয় (DHCP)। এটি একই রাখার জন্য এটি সেখানে সংরক্ষণ করুন।
net-v6-off-hint = সার্ভার এই সংযোগে IPv6 ব্যবহার করবে না।
net-mtu = MTU
net-mtu-hint = স্বয়ংক্রিয় জন্য খালি. জাম্বো ফ্রেমের জন্য 9000, যদি নেটওয়ার্কের প্রতিটি ডিভাইস তাদের সমর্থন করে।
net-revert-note = যদি ড্যাশবোর্ড পরে সার্ভারে পৌঁছাতে না পারে, তবে পুরানো সেটিংস দুই মিনিট পরে নিজেরাই ফিরে আসে।
net-address-title = { $name } এর সেটিংস
net-review-title = নেটওয়ার্ক পরিবর্তন করবেন?
net-apply = প্রয়োগ করুন
net-applied = প্রয়োগ করা হয়েছে। দুই মিনিটের মধ্যে এই পৃষ্ঠা থেকে পরিবর্তন রাখুন।
net-bond-add = একসাথে দুটি কেবল ব্যবহার করুন...
net-bond-title = একসাথে তারগুলি ব্যবহার করুন ({ $name })
net-bond-mode = মোড
net-bond-active-backup = ফেইলওভার
net-bond-lacp = লিঙ্ক একত্রীকরণ (LACP)
net-bond-balance-alb = লোড ব্যালেন্সিং
net-bond-active-backup-hint = একটি তারের ট্রাফিক বহন; এটি ব্যর্থ হলে অন্য কেউ দখল করে নেয়। যেকোনো সুইচ দিয়ে কাজ করে।
net-bond-lacp-hint = তারগুলি আরও ব্যান্ডউইথের জন্য একসাথে কাজ করে। সুইচটি অবশ্যই LACP সমর্থন করবে এবং এই পোর্টগুলির জন্য এটি চালু করতে হবে।
net-bond-balance-alb-hint = সুইচ সমর্থন ছাড়াই তারের উপর ট্রাফিক ছড়িয়ে দেয়।
net-bond-members = সংযোগ
net-vlan-add = একটি VLAN যোগ করুন...
net-vlan-title = একটি VLAN যোগ করুন
net-vlan-parent = চালু
net-vlan-id = VLAN ID
net-vlan-id-hint = 1 থেকে 4094, আপনার সুইচে সেট হিসাবে।
net-share-title = VM এবং অ্যাপের সাথে শেয়ার করা
net-share-description = তারযুক্ত সংযোগে একটি সেতু ভার্চুয়াল মেশিন এবং অ্যাপের হোম নেটওয়ার্কে তাদের নিজস্ব ঠিকানা থাকতে দেয়।
net-share = VM এবং অ্যাপের সাথে নেটওয়ার্ক কানেকশন শেয়ার করুন
net-share-on = সেতু { $name } { $port } এ।
net-share-off = বন্ধ ভিএম তাদের নিজস্ব ব্যক্তিগত নেটওয়ার্ক ব্যবহার করে।
net-share-title-dialog = নেটওয়ার্ক সংযোগ শেয়ার করবেন?
net-share-confirm = শেয়ার
net-share-stop-title = নেটওয়ার্ক সংযোগ শেয়ার করা বন্ধ করবেন?
net-share-stop = শেয়ার করা বন্ধ করুন
net-pending-title = নতুন নেটওয়ার্ক সেটিংস রাখবেন?
net-pending-body = পরিবর্তিত হয়েছে: { $what }। আপনি সেগুলি না রাখলে, পুরানো সেটিংস { $time } এ ফিরে আসবে৷
net-reconnecting = সার্ভারে পুনরায় সংযোগ করা হচ্ছে...
net-keep = রাখা
net-undo = পূর্বাবস্থায় ফেরান
net-kept = নতুন নেটওয়ার্ক সেটিংস রাখা হয়
net-undone = পুরনো নেটওয়ার্ক সেটিংস ফিরে এসেছে
net-decide-failed = যে কাজ করেনি
net-tailscale-title = টেলস্কেলের সাহায্যে যেকোনো জায়গা থেকে এটি পৌঁছান
net-tailscale-hint = টেলস্কেল অ্যাপটি ইনস্টল করুন: সার্ভারটি রাউটারে পোর্ট না খুলেই আপনার টেলনেটে যোগ দেয়।
net-tailscale-open = টেলস্কেল পান...
plan-net-interface = সংযোগ
plan-net-fixed = { $address }, গেটওয়ে { $gateway }
plan-net-bond = বন্ড
plan-net-address-from = এর ঠিকানা নেয়
plan-net-bridge = সেতু
plan-net-bridge-detail = { $port }-এ সার্ভারের সংযোগ একটি শেয়ার্ড ব্রিজে চলে যায় ({ $name })৷
plan-net-remove = সরিয়ে দেয়
plan-net-ports-back = { $ports } তাদের নিজস্ব সংযোগ ফিরে পান
plan-net-cuts-off = এই সংযোগটি ড্যাশবোর্ড বহন করে: পরিবর্তন করার সময় এটি একটি মুহুর্তের জন্য নেমে যায়।
plan-net-revert = যদি পরে ড্যাশবোর্ড সার্ভারে পৌঁছাতে না পারে, তাহলে পুরানো সেটিংস { $seconds } সেকেন্ড পরে ফিরে আসবে।

## VPN
vpn-title = VPN (ওয়্যারগার্ড)
vpn-description = বাড়ি থেকে দূরে সার্ভারে পৌঁছান। জোড়া কম্পিউটার স্বয়ংক্রিয়ভাবে সংযোগ; এখানে ফোন এবং অন্যান্য ল্যাপটপ যোগ করুন।
vpn-unavailable = VPN সেটিংস অনুপলব্ধ৷
vpn-off = বন্ধ
vpn-off-hint = যেকোন জায়গা থেকে ড্যাশবোর্ড, শেয়ার এবং অ্যাপে পৌঁছাতে এটি চালু করুন।
vpn-set-up = সেট আপ...
vpn-change = পরিবর্তন...
vpn-on = { $endpoint } এ চালু
vpn-reach-server = সহকর্মীরা শুধুমাত্র এই সার্ভারে পৌঁছান।
vpn-reach-lan = সহকর্মীরা এই সার্ভার এবং হোম নেটওয়ার্কে ({ $networks }) পৌঁছায়।
vpn-not-running = চলছে না
vpn-router = আপনার রাউটারে পোর্ট ফরোয়ার্ড করুন
vpn-router-hint = এই সার্ভারে আপনার রাউটারে UDP পোর্ট { $port } ফরওয়ার্ড করুন, অথবা সহকর্মীরা বাইরে থেকে সংযোগ করতে পারবে না।
vpn-add = একটি ফোন বা ল্যাপটপ যোগ করুন...
vpn-peer-name = নাম
vpn-peer-name-placeholder = আনার ফোন
vpn-add-hint = পরবর্তী স্ক্রীনটি ওয়্যারগার্ড অ্যাপের জন্য একবার QR code দেখায়।
vpn-add-create = তৈরি করুন
vpn-added-title = সংযোগ করুন { $name }
vpn-added-scan = WireGuard অ্যাপে, একটি টানেল যোগ করুন এবং এই কোডটি স্ক্যান করুন বা ফাইলটি আমদানি করুন।
vpn-added-once = এই কোডটি ডিভাইসের ব্যক্তিগত কী ধারণ করে। এটা শুধুমাত্র এখন দেখানো হয়; সার্ভার এটা রাখে না।
vpn-added-download = ফাইলটি ডাউনলোড করুন
vpn-added-done = সম্পন্ন
vpn-qr = ওয়্যারগার্ড কনফিগারেশন সহ QR code
vpn-peer-seen = শেষ দেখা { $when }
vpn-peer-never = কখনো সংযুক্ত হয়নি
vpn-peer-paired = পেয়ার করা কম্পিউটার
vpn-peer-remove = সরান
vpn-peer-remove-title = VPN থেকে { $name } সরান?
vpn-peer-removed = VPN থেকে { $name } সরানো হয়েছে
vpn-no-peers = এখনো কোনো ফোন বা ল্যাপটপ নেই
vpn-no-peers-hint = এটির QR code পেতে একটি যোগ করুন।
vpn-settings-title = VPN
vpn-settings-save = সংরক্ষণ করুন
vpn-settings-saved = VPN সেটিংস সংরক্ষিত৷
vpn-enabled = VPN চালু
vpn-endpoint = আপনার বাড়ির ইন্টারনেট ঠিকানা
vpn-endpoint-hint = নাম বা ঠিকানা ফোন ডায়াল করে, যেমন একটি গতিশীল DNS নাম। এটি আপনার রাউটারে পৌঁছাতে হবে।
vpn-port = বন্দর
vpn-port-hint = রাউটারে ফরওয়ার্ড করার জন্য UDP পোর্ট। 51820 স্বাভাবিক।
vpn-lan = হোম নেটওয়ার্কেও পৌঁছান
vpn-lan-hint = সমবয়সীরা শুধুমাত্র এই সার্ভার নয়, বাড়িতে প্রিন্টার, রাউটার এবং অন্যান্য ডিভাইসও ব্যবহার করতে পারে।
plan-vpn-on = { $endpoint }:{ $port } এ চালু
plan-vpn-off = বন্ধ; প্রতিটি সহকর্মী সংযোগ বিচ্ছিন্ন করে
plan-vpn-lan-yes = হ্যাঁ, এই সার্ভারের মাধ্যমে
plan-vpn-lan-no = না, শুধুমাত্র এই সার্ভার
net-advanced = উন্নত
net-rename-confirm = নাম পরিবর্তন করুন
net-share-explain = সার্ভারের তারযুক্ত সংযোগ একটি ভাগ করা সেতুতে চলে যায়, তাই ভার্চুয়াল মেশিন এবং অ্যাপ সরাসরি হোম নেটওয়ার্কে যোগ দিতে পারে।
net-share-effect-move = সার্ভার তার ঠিকানা রাখে; রাউটার একই ডিভাইস দেখে।
net-share-effect-drop = পরিবর্তন করার সময় ড্যাশবোর্ড এক মুহূর্তের জন্য ড্রপ করে।
net-share-effect-vms = "হোম নেটওয়ার্ক" এ সেট করা VM এবং অ্যাপ আপনার রাউটার থেকে ঠিকানা পায়।
vpn-peers = ফোন এবং ল্যাপটপ
vpn-peer-remove-button = সরান...
nav-automation = অটোমেশন

## Virtual machines

nav-vms = ভার্চুয়াল মেশিন
nav-system-devices = সিস্টেম ডিভাইস
vms-title = ভার্চুয়াল মেশিন
vms-description = { $count ->
    [0]এই সার্ভারে Windows, Linux এবং অন্যান্য সিস্টেম চালান
   *[other]{ $count } এর মধ্যে { $running } চলছে
}
vms-machines = মেশিন
vms-library = ISO লাইব্রেরি
vms-new = নতুন ভিএম
vms-unavailable = ভার্চুয়াল মেশিন অনুপলব্ধ
vms-no-kvm = এই সার্ভার ভার্চুয়াল মেশিন চালাতে পারে না
vms-none = এখনো কোনো ভার্চুয়াল মেশিন নেই
vms-none-hint = ISO লাইব্রেরিতে একটি ইনস্টলার ইমেজ থেকে একটি তৈরি করুন।
vms-need-pool = ভার্চুয়াল মেশিন একটি পুলের উপর বাস করে। প্রথমে একটি পুল তৈরি করুন।
vms-jobs = চলমান
vms-templates = টেমপ্লেট
vms-templates-hint = নতুন VM-এর জন্য শুরুর পয়েন্ট। টেমপ্লেট শুরু করা যাবে না।
vms-autostart-badge = সার্ভার দিয়ে শুরু হয়
vm-size = { $cpus ->
    [one]1 CPU
   *[other]{ $cpus } CPU
}· { $memory }
vm-state-running = চলমান
vm-state-paused = বিরত
vm-state-shuttingDown = বন্ধ হচ্ছে
vm-state-stopped = বন্ধ
vm-state-crashed = বিধ্বস্ত
vm-state-unavailable = অনুপলব্ধ
vm-os-windows11 = Windows 11
vm-os-linux = Linux
vm-os-generic = অন্য সিস্টেম
vm-os-windows11-hint = UEFI সহ Secure Boot, একটি TPM এবং VirtIO ড্রাইভার
vm-os-linux-hint = দ্রুত ভার্টিও ডিভাইস যা প্রতিটি বর্তমান ডিস্ট্রিবিউশন সমর্থন করে
vm-os-generic-hint = অনুকরণ করা ডিভাইস যা অতিরিক্ত ড্রাইভার ছাড়া কাজ করে
vm-template = টেমপ্লেট
vm-back = ভার্চুয়াল মেশিনে ফিরে যান
vm-unavailable = এই ভার্চুয়াল মেশিনটি অনুপলব্ধ৷
vm-tabs = ভার্চুয়াল মেশিন
vm-tab-overview = সংক্ষিপ্ত বিবরণ
vm-tab-console = পর্দা
vm-tab-hardware = হার্ডওয়্যার
vm-tab-snapshots = স্ন্যাপশট
vm-tab-backups = ব্যাকআপ
vm-tab-logs = লগ
vm-tab-settings = সেটিংস
vm-about = সম্পর্কে
vm-addresses = নেটওয়ার্ক ঠিকানা
vm-no-address = কোন ঠিকানা এখনও রিপোর্ট করা হয়নি
vm-overview-stopped = ভিএম চালানোর সময় লাইভ ফিগার দেখা যায়।
vm-change = পরিবর্তন...
vm-remove = সরান
vm-save = সংরক্ষণ করুন
vm-saved = সংরক্ষিত
vm-next = পরবর্তী
vm-working = কাজ করছে...
vm-used-by = { $vms } দ্বারা ব্যবহৃত
vm-rate = { $rate }/s
vm-plan-vm = ভার্চুয়াল মেশিন
vm-name = নাম
vm-name-hint = ছোট হাতের অক্ষর, অঙ্ক এবং ড্যাশ, একটি অক্ষর দিয়ে শুরু।
vm-name-invalid = একটি অক্ষর দিয়ে শুরু করে ছোট হাতের অক্ষর, সংখ্যা এবং ড্যাশ ব্যবহার করুন।
vm-name-taken = এই নামের একটি VM বিদ্যমান।
vm-pool = পুল
vm-pool-hint = VM-এর ডিস্ক, ফার্মওয়্যার সেটিংস এবং TPM এখানে রাখা হয়েছে, তাই স্ন্যাপশট এবং ব্যাকআপগুলি তাদের অন্তর্ভুক্ত করে।
vm-deleted = { $name } মুছে ফেলা হয়েছে

## Power

vm-action-start = শুরু করুন
vm-action-shutdown = বন্ধ করুন
vm-action-reboot = পুনরায় চালু করুন
vm-action-pause = বিরত দিন
vm-action-resume = চালিয়ে যান
vm-action-force-off = জোর করে বন্ধ করুন
vm-action-reset = রিসেট করুন
vm-power-done-start = { $name } শুরু হচ্ছে
vm-power-done-shutdown = { $name } বন্ধ হচ্ছে
vm-power-done-reboot = { $name } পুনরায় চালু হচ্ছে
vm-power-done-pause = { $name } বিরাম দেওয়া হয়েছে
vm-power-done-resume = { $name } আবার চলছে
vm-power-done-force-off = { $name } বন্ধ করা হয়েছে
vm-power-done-reset = { $name } রিসেট করা হয়েছে
vm-power-failed = { $name } এতে সাড়া দেয়নি
vm-force-off-title = জোর করে { $name } বন্ধ করবেন?
vm-force-off-body = এটি পাওয়ার কর্ড টানার মত। VM-এ অসংরক্ষিত কাজ হারিয়ে গেছে, এবং এর ফাইল সিস্টেমের পরবর্তী শুরুতে চেক করার প্রয়োজন হতে পারে।

## Live figures

vm-stat-cpu = CPU
vm-stat-cpu-detail = { $count ->
    [one]এর ভার্চুয়াল CPU
   *[other]এর { $count } ভার্চুয়াল সিপিইউ
}
vm-stat-memory = স্মৃতি
vm-stat-memory-detail = { $total } এর
vm-stat-disk = ডিস্ক
vm-stat-disk-detail = { $read }/s পড়ুন · { $write }/s লিখুন
vm-stat-network = নেটওয়ার্ক
vm-stat-network-detail = ↓ { $down }/s · ↑ { $up }/s

## Screen

vm-console-idle = সংযুক্ত নয়
vm-console-connecting = সংযোগ হচ্ছে…
vm-console-connected = সংযুক্ত
vm-console-closed = সংযোগ বিচ্ছিন্ন
vm-console-failed = সংযোগ বিচ্ছিন্ন
vm-console-off = VM বন্ধ আছে
vm-console-lost = VM এর স্ক্রিনের সাথে সংযোগটি হারিয়ে গেছে।
vm-console-stopped = VM এর স্ক্রীন দেখতে শুরু করুন।
vm-console-cad = Ctrl+Alt+Del
vm-console-fullscreen = পূর্ণ পর্দা
vm-console-reconnect = পুনরায় সংযোগ করুন
vm-console-hint = স্ক্রিনটি ড্যাশবোর্ডের সুরক্ষিত সংযোগের মাধ্যমে রিলে করা হয়। টাইপ করতে এটি ক্লিক করুন; আপনি বাইরে ক্লিক না করা পর্যন্ত কীগুলি ভিএম-এ যায়।

## Hardware

vm-hw-stop-first = VM এর হার্ডওয়্যার পরিবর্তন করতে বন্ধ করুন। এটি চালানোর সময় আপনি CD/DVD ড্রাইভ এবং মেমরি পরিবর্তন করতে পারেন যদি এটি সামঞ্জস্যযোগ্য হয়।
vm-hw-processor = প্রসেসর এবং মেমরি
vm-hw-cpu-value = { $count ->
    [one]1 ভার্চুয়াল CPU
   *[other]{ $count } ভার্চুয়াল সিপিইউ
}
vm-hw-topology = { $sockets } সকেট × { $cores } কোর × { $threads } থ্রেড
vm-hw-pinned = { $cpus } এ পিন করা হয়েছে
vm-hw-balloon-on = সামঞ্জস্যযোগ্য, { $current } দিয়ে শুরু হয়
vm-hw-balloon-off = স্থির আকার
vm-hw-hugepages = বিশাল পাতা
vm-hw-tpm-on = TPM 2.0
vm-hw-tpm-off = না TPM
vm-hw-storage = ডিস্ক এবং ড্রাইভ
vm-hw-disk-volume = { $id } · { $size }
vm-hw-disk-physical = { $id } · { $model }
vm-hw-disk-used = { $used } পুলে ব্যবহার করা হয়েছে
vm-hw-grow = বাড়া…
vm-hw-passthrough = শারীরিক ডিস্ক
vm-hw-cdrom = CD/DVD ড্রাইভ
vm-hw-cdrom-empty = খালি
vm-hw-cdrom-live = ভিএম চালানোর সময় ডিস্ক পরিবর্তন করা একটি বাস্তব ড্রাইভে অদলবদল করার মতো।
vm-hw-cdrom-add = ড্রাইভ যোগ করুন
vm-hw-disk-add = ডিস্ক যোগ করুন
vm-hw-network = নেটওয়ার্ক
vm-hw-nic-add = নেটওয়ার্ক অ্যাডাপ্টার যোগ করুন
vm-hw-no-network = নেটওয়ার্ক অ্যাডাপ্টার নেই
vm-hw-mac-auto = MAC স্বয়ংক্রিয়ভাবে নির্বাচিত
vm-hw-passthrough-title = পাস-থ্রু ডিভাইস
vm-hw-no-passthrough = কোনো PCI বা USB ডিভাইস নেই
vm-hw-pci-choose = PCI ডিভাইস…
vm-hw-usb-choose = USB ডিভাইস...
vm-hw-rom = ROM { $rom }
vm-hw-folders = শেয়ার করা ফোল্ডার
vm-hw-folders-hint = সার্ভার শেয়ার করে VM virtiofs সহ মাউন্ট করতে পারে।
vm-hw-no-folders = কোনো শেয়ার করা ফোল্ডার নেই
vm-hw-folder-add = শেয়ার করা ফোল্ডার যোগ করুন
vm-hw-folder-mount = মাউন্ট ট্যাগ { $tag }
vm-hw-read-only = শুধু পড়ার জন্য
vm-hw-apply = প্রয়োগ করুন
vm-hw-done = { $name } পরিবর্তন করা হয়েছে
vm-hw-cpu-title = { $name } এর প্রসেসর
vm-hw-memory-title = { $name } এর স্মৃতি
vm-hw-firmware-title = { $name } এর ফার্মওয়্যার
vm-hw-disk-resize = ডিস্ক বাড়ান
vm-hw-disk-remove = { $name } থেকে এই ডিস্কটি সরাবেন?
vm-hw-cdrom-title = CD/DVD ড্রাইভ
vm-hw-cdrom-remove = এই ড্রাইভটি সরাতে চান?
vm-hw-nic-title = নেটওয়ার্ক অ্যাডাপ্টার
vm-hw-nic-remove = এই নেটওয়ার্ক অ্যাডাপ্টার সরাবেন?
vm-hw-pci-title = { $name } এর জন্য PCI ডিভাইস
vm-hw-usb-title = { $name } এর জন্য USB ডিভাইস
vm-hw-folder-remove = এই ফোল্ডারটি শেয়ার করা বন্ধ করবেন?
vm-firmware = ফার্মওয়্যার
vm-firmware-bios = BIOS
vm-firmware-uefi = UEFI
vm-firmware-uefiSecureBoot = UEFI এর সাথে Secure Boot
vm-tpm = TPM 2.0
vm-tpm-hint = একটি অনুকরণ করা TPM, VM এর ডিস্কের সাথে রাখা। Windows 11 এর একটি প্রয়োজন।
vm-cpu-sockets = সকেট
vm-cpu-cores = কোর
vm-cpu-threads = কোর প্রতি থ্রেড
vm-cpu-total = { $count ->
    [one]1 ভার্চুয়াল CPU
   *[other]{ $count } ভার্চুয়াল সিপিইউ
}
vm-cpu-total-host = { $count ->
    [one]1 ভার্চুয়াল CPU
   *[other]{ $count } ভার্চুয়াল সিপিইউ
}এই সার্ভারের { $host }
vm-cpu-invalid = কমপক্ষে 1 এর পূর্ণ সংখ্যা লিখুন।
vm-cpu-pinning = হোস্ট সিপিইউতে পিন করুন
vm-cpu-pinning-hint = ঐচ্ছিক: { $count } হোস্ট সিপিইউ বেছে নিন, প্রতি ভার্চুয়াল CPU ({ $chosen } নির্বাচিত) প্রতি একটি। পিনিং ছাড়াই, সার্ভার তাদের অবাধে সময়সূচী করে।
vm-cpu-chip = কোর { $core }, সকেট { $socket }
vm-cpu-unpin = পিন করবেন না
vm-memory-max = মেমরি (GiB)
vm-memory-host = এই সার্ভারে { $total } আছে; { $free } এখন বিনামূল্যে।
vm-memory-balloon = সামঞ্জস্যযোগ্য মেমরি
vm-memory-balloon-hint = সার্ভার VM ব্যবহার করছে না এমন মেমরি ফিরিয়ে নিতে পারে।
vm-memory-current = মেমরি শুরু হচ্ছে (GiB)
vm-memory-live = একবারে চলমান VM এ প্রয়োগ করা হয়েছে।
vm-memory-hugepages = বিশাল পাতা
vm-memory-hugepages-hint = অতিথিদের দাবি করার জন্য দ্রুত মেমরি। VM চালানোর সময় সংরক্ষিত; সামঞ্জস্যযোগ্য মেমরির সাথে নয়।
vm-disk-kind = সদয়
vm-disk-kind-volume = পুলে নতুন ভার্চুয়াল ডিস্ক
vm-disk-kind-physical = একটি সম্পূর্ণ শারীরিক ডিস্ক
vm-disk-size = আকার (GiB)
vm-disk-size-hint = { $pool }-এ স্পেস শুধুমাত্র VM লেখার মতো ব্যবহার করা হয়।
vm-disk-grow-hint = ডিস্ক শুধুমাত্র বৃদ্ধি হতে পারে. পরে VM-এর ভিতরে পার্টিশন বাড়ান।
vm-disk-format = চিত্র বিন্যাস
vm-disk-format-hint = btrfs পুলে ব্যবহার করা হয়। ZFS পুল সবসময় একটি ভলিউম ব্যবহার করে।
vm-format-raw = কাঁচা (দ্রুততম)
vm-format-qcow2 = qcow2
vm-disk-physical = ডিস্ক
vm-disk-physical-hint = VM এটিতে সবকিছু পড়তে এবং পরিবর্তন করতে পারে।
vm-disk-physical-none = কোনও ডিস্ক বিনামূল্যে নয়: পুলের ডিস্ক, সিস্টেম ডিস্ক এবং আমদানি করা ডিস্ক কোনও ভিএমকে দেওয়া যাবে না।
vm-disk-bus = সংযোগ
vm-bus-virtio = VirtIO (দ্রুততম)
vm-bus-sata = SATA (ড্রাইভার ছাড়া কাজ করে)
vm-bus-scsi = VirtIO SCSI
vm-net-mode = নেটওয়ার্ক
vm-net-nat = ব্যক্তিগত নেটওয়ার্ক (NAT)
vm-net-lan = হোম নেটওয়ার্ক
vm-net-bridge = সেতু
vm-net-lan-on = { $iface } এর মাধ্যমে হোম নেটওয়ার্ক
vm-net-bridge-on = সেতু { $bridge }
vm-net-nat-hint = ভিএম সার্ভারের মাধ্যমে ইন্টারনেটে পৌঁছায়। হোম নেটওয়ার্কের কিছুই VM-এ পৌঁছাতে পারে না।
vm-net-lan-hint = VM আপনার রাউটার থেকে তার নিজস্ব ঠিকানা পায়। সার্ভার নিজেই এটি এইভাবে পৌঁছাতে পারে না; অন্যান্য ডিভাইস করতে পারে।
vm-net-bridge-hint = VM সার্ভারে একটি বিদ্যমান নেটওয়ার্ক সেতুতে যোগদান করে।
vm-net-interface = তারযুক্ত ইন্টারফেস
vm-net-uplink = { $name } (সার্ভারের সংযোগ)
vm-net-bridge-name = সেতু
vm-net-model = নেটওয়ার্ক কার্ড
vm-nic-virtio = VirtIO (দ্রুততম)
vm-nic-e1000e = Intel e1000e (ড্রাইভার ছাড়া কাজ করে)
vm-net-mac = MAC ঠিকানা
vm-net-mac-hint = স্বয়ংক্রিয়ভাবে একটি বেছে নিতে খালি ছেড়ে দিন।
vm-pci-hint = একটি IOMMU গ্রুপের ডিভাইসগুলি শুধুমাত্র একটি VM-কে একসাথে দেওয়া যেতে পারে, তাই একটি বেছে নেওয়ার মাধ্যমে এটির গ্রুপ নির্বাচন করা হয়। পরিকল্পনা অন্য কিছু জানার তালিকা.
vm-pci-group = IOMMU গ্রুপ { $id }
vm-pci-no-group = একটি IOMMU গ্রুপে নয়
vm-pci-rom = অপশন রম (vBIOS)
vm-pci-rom-none = কার্ডের নিজস্ব
vm-pci-rom-hint = কিছু GPU-এর একটি VM-তে শুরু করার জন্য একটি ROM ফাইলের প্রয়োজন হয়। ISO লাইব্রেরিতে রম আপলোড করুন।
pci-kind-gpu = GPU
pci-kind-audio = অডিও
pci-kind-usb = USB নিয়ামক
pci-kind-network = নেটওয়ার্ক
pci-kind-storage = সংরক্ষণ
pci-kind-bridge = সেতু
pci-kind-other = অন্যান্য
pci-no-driver = চালক নেই
pci-host-use = সার্ভারের এটি প্রয়োজন: এটি { $use }
vm-usb-none = কোনো USB ডিভাইস সংযুক্ত নেই৷
vm-usb-detail = { $id } পোর্টে { $port }
vm-usb-hint = একটি বাছাই করা ডিভাইস তার আইডির সাথে মিলে যায়, তাই এটি যেকোনো পোর্টে VM অনুসরণ করে। এটি আনপ্লাগ করা হলে VM এখনও শুরু হয়।
vm-folder-share = শেয়ার
vm-folder-tag = মাউন্ট ট্যাগ
vm-folder-tag-hint = Linux এ: mount -t virtiofs { $tag } /mnt

## Snapshots and copies

vm-snap-title = { $count ->
    [0]কোনো স্ন্যাপশট নেই
    [one]1 স্ন্যাপশট
   *[other]{ $count } স্ন্যাপশট
}
vm-snap-description = একটি স্ন্যাপশট ডিস্ক, ফার্মওয়্যার সেটিংস, TPM এবং কনফিগারেশনকে এখনকার মতো রাখে।
vm-snap-none = ঝুঁকিপূর্ণ কিছু চেষ্টা করার আগে একটি স্ন্যাপশট নিন।
vm-snap-used = { $used } ব্যবহার করে
vm-snap-while-running = দৌড়ানোর সময় নেওয়া
vm-snap-take = স্ন্যাপশট নিন
vm-snap-take-title = { $name } এর স্ন্যাপশট
vm-snap-taken = { $name } এর স্ন্যাপশট নেওয়া হয়েছে৷
vm-snap-label = লেবেল
vm-snap-label-placeholder = আপডেটের আগে
vm-snap-running-hint = ভিএম চলছে: স্ন্যাপশটটি হঠাৎ পাওয়ার কাটার মতো। পরিষ্কারের জন্য প্রথমে এটি বন্ধ করুন।
vm-snap-rollback = রোল ব্যাক
vm-snap-rollback-title = রোল { $name } পিছনে?
vm-snap-rollback-hint = VM { $when }-এ যেভাবে ছিল সেখানে ফিরে আসে। তারপর থেকে পরিবর্তনগুলি হারিয়ে গেছে।
vm-snap-rollback-later = { $count ->
    [one]নতুন স্ন্যাপশটটিও সরানো হয়েছে।
   *[other]{ $count } নতুন স্ন্যাপশটগুলিও সরানো হয়েছে৷
}
vm-snap-rolled-back = { $name } ফিরিয়ে আনা হয়েছে
vm-snap-delete-title = এই স্ন্যাপশট মুছবেন?
vm-snap-deleted = স্ন্যাপশট মুছে ফেলা হয়েছে
vm-copies-title = কপি
vm-copies-hint = একটি ক্লোন হল একই ডিস্ক সহ একটি নতুন VM। একটি টেমপ্লেট হল নতুন VM-এর জন্য একটি সূচনা বিন্দু।
vm-copies-template-hint = এই টেমপ্লেট থেকে তৈরি নতুন VM এর কপি হিসেবে শুরু হয়।
vm-copies-clone = ক্লোন
vm-copies-clone-hint = নতুন নেটওয়ার্ক ঠিকানা এবং পরিচয় সহ একটি নতুন VM।
vm-copies-clone-button = ক্লোন...
vm-copies-clone-title = ক্লোন { $name }
vm-copies-template = টেমপ্লেট হিসাবে সংরক্ষণ করুন
vm-copies-template-row-hint = এই ধরনের আরও ভিএম তৈরির জন্য একটি কপি যা শুরু করা যাবে না।
vm-copies-template-button = টেমপ্লেট হিসাবে সংরক্ষণ করুন
vm-copies-template-title = { $name } থেকে টেমপ্লেট
vm-copies-from-template = এই টেমপ্লেট থেকে নতুন VM
vm-copies-from-template-hint = এটি এই টেমপ্লেটের ডিস্ক এবং হার্ডওয়্যার দিয়ে শুরু হয়।
vm-copies-new-vm = নতুন ভিএম…
vm-copies-as-template = এটি একটি টেমপ্লেট করুন
vm-copies-as-template-hint = টেমপ্লেট শুরু করতে পারে না; তাদের থেকে নতুন ভিএম তৈরি করা হয়।
vm-copies-done = { $name } তৈরি করা হয়েছে
vm-copies-dependents = এটি থেকে তৈরি: { $vms }
vm-copies-dependents-hint = তারা এর ডিস্ক ব্লকগুলি ভাগ করে নেয়, তাই এই ভিএমটি থাকা অবস্থায় মুছে ফেলা যাবে না।

## Backups

vm-backup-title = ব্যাকআপ
vm-backup-description = VM-এর ডিস্কের কপি, ফার্মওয়্যার সেটিংস, TPM এবং একটি পুলের কনফিগারেশন, প্রতিটি ফাইলের জন্য একটি SHA-256 সহ।
vm-backup-schedule-off = কোনো নির্ধারিত ব্যাকআপ নেই
vm-backup-schedule-daily = প্রতিদিন { $hour } এ পুলে “{ $pool }”, রেখে { $keep }
vm-backup-schedule-weekly = প্রতি { $day } এ { $hour } পুলে “{ $pool }”, রেখে { $keep }
vm-backup-schedule-hint = সেই সময়ে বন্ধ থাকা একটি সার্ভার শুরু হলে তা ধরা পড়ে।
vm-backup-schedule-title = { $name } এর নির্ধারিত ব্যাকআপ
vm-backup-schedule-on = একটি সময়সূচী ব্যাক আপ
vm-backup-schedule-saved = সময়সূচী সংরক্ষিত
vm-backup-frequency = কত ঘন ঘন
vm-backup-daily = প্রতিদিন
vm-backup-weekly = প্রতি সপ্তাহে
vm-backup-weekday = দিন
vm-backup-hour = সময়
vm-backup-keep = রাখার জন্য ব্যাকআপ
vm-backup-pool = পুল
vm-backup-pool-hint = ব্যাকআপগুলি এই পুলের ভিএম-ব্যাকআপ ডেটাসেটে যায়৷
vm-backup-same-pool = VM এর নিজস্ব পুলের ব্যাকআপগুলি সেই পুলের সাথে হারিয়ে গেছে। আপনার যদি একটি থাকে তবে অন্য একটি পুল বেছে নিন।
vm-backup-physical = VM-এ দেওয়া ফিজিক্যাল ডিস্কগুলির ব্যাক আপ নেওয়া হয় না।
vm-backup-now = এখন ব্যাক আপ
vm-backup-now-title = ব্যাক আপ { $name }
vm-backup-started = ব্যাক আপ নেওয়া হচ্ছে { $name }
vm-backup-list = { $count ->
    [0]কোনো ব্যাকআপ নেই
    [one]1 ব্যাকআপ
   *[other]{ $count } ব্যাকআপ
}
vm-backup-none = এখনো কোনো ব্যাকআপ নেই।
vm-backup-where = পুলে "{ $pool }" · { $size }
vm-backup-incomplete = অসম্পূর্ণ
vm-backup-files = { $count ->
    [one]1টি ফাইল এবং এর SHA-256
   *[other]{ $count } ফাইল এবং তাদের SHA-256
}
vm-backup-restore = পুনরুদ্ধার করুন...
vm-backup-restore-title = একটি ব্যাকআপ পুনরুদ্ধার করুন
vm-backup-restore-hint = VM { $when }-এ যেমন ছিল তেমনি একটি নতুন VM হিসেবে পুনরুদ্ধার করে।
vm-backup-restore-name-hint = একটি নতুন নাম ব্যবহার করুন, অথবা নিজের নামে পুনরুদ্ধার করতে প্রথমে আসল VM মুছুন।
vm-backup-restore-started = পুনরুদ্ধার করা হচ্ছে { $name }
vm-backup-delete-title = এই ব্যাকআপ মুছবেন?
vm-backup-deleted = ব্যাকআপ মুছে ফেলা হয়েছে
vm-job-backup = ব্যাক আপ নেওয়া হচ্ছে { $vm }
vm-job-restore = পুনরুদ্ধার করা হচ্ছে { $vm }

## Settings

vm-settings-start = শুরু হচ্ছে
vm-settings-autostart = সার্ভার দিয়ে শুরু করুন
vm-settings-autostart-on = সার্ভার দিয়ে শুরু হয়
vm-settings-autostart-off = সার্ভার দিয়ে শুরু হয় না
vm-settings-autostart-hint = VMগুলি ক্রমানুসারে শুরু হয়, সর্বনিম্ন প্রথমে, সার্ভারের স্টোরেজ প্রস্তুত হওয়ার পরে।
vm-settings-autostart-detail = { $order } অর্ডার করুন, তারপর পরবর্তী VM এর আগে { $delay } সেকেন্ড অপেক্ষা করুন
vm-settings-start-title = শুরু হচ্ছে { $name }
vm-settings-order = অর্ডার
vm-settings-order-hint = লোয়ার প্রথমে শুরু হয়।
vm-settings-delay = পরে অপেক্ষা করুন (সেকেন্ড)
vm-settings-delay-hint = পরবর্তী ভিএম শুরু করার আগে।
vm-settings-about = এই VM সম্পর্কে
vm-settings-no-description = কোন বর্ণনা নেই
vm-settings-description = বিবরণ
vm-settings-description-title = বিবরণ
vm-settings-created = তৈরি করা হয়েছে { $when }
vm-settings-is-template = এটি একটি টেমপ্লেট
vm-settings-make-template = টেমপ্লেটে রূপান্তর করুন
vm-settings-is-template-hint = এটি শুরু করতে এটিকে একটি VM-এ ফিরিয়ে দিন।
vm-settings-make-template-hint = এই VM নিজেই টেমপ্লেট হয়ে যায়; কিছুই অনুলিপি করা হয় না। এটি আর শুরু করতে পারে না এবং এটি থেকে নতুন VM তৈরি করা হয়।
vm-settings-template-do = রূপান্তর করুন
vm-settings-template-undo = ভিএম তৈরি করুন
vm-settings-template-do-title = { $name } কে একটি টেমপ্লেটে রূপান্তর করবেন?
vm-settings-template-undo-title = { $name } কে আবার একটি VM-এ পরিণত করবেন?
vm-settings-danger = মুছুন
vm-settings-delete = এই VM মুছুন
vm-settings-delete-hint = এর ভার্চুয়াল ডিস্ক এবং স্ন্যাপশট মুছে ফেলা হয়েছে। এটি দেওয়া ভৌত ডিস্ক পরিবর্তন করা হয় না. ব্যাকআপ রাখা হয়।
vm-settings-delete-button = VM মুছুন
vm-settings-delete-title = { $name } মুছবেন?
vm-logs-empty = এখনো কিছু লগ করা হয়নি.
vm-logs-refresh = রিফ্রেশ করুন

## New VM

vm-create-title = নতুন ভার্চুয়াল মেশিন
vm-create-step = { $count } এর { $step } ধাপ: { $name }
vm-create-steps = ধাপ
vm-create-step-os = সিস্টেম
vm-create-step-basics = নাম এবং ইনস্টলার
vm-create-step-cpu = প্রসেসর এবং মেমরি
vm-create-step-storage = ডিস্ক
vm-create-step-network = নেটওয়ার্ক
vm-create-no-pool = প্রথমে একটি পুল তৈরি করুন: ভার্চুয়াল মেশিনগুলি একটি পুলে বাস করে।
vm-create-no-library = প্রথমে ISO লাইব্রেরিতে ইনস্টলার ছবি যোগ করুন, অথবা একটি খালি ড্রাইভ দিয়ে VM তৈরি করুন।
vm-library-open = ISO লাইব্রেরি খুলুন
vm-create-iso = ইনস্টলার ইমেজ
vm-create-no-iso = কিছুই নেই (খালি ড্রাইভ)
vm-create-iso-hint = ISO লাইব্রেরি থেকে।
vm-iso-downloading-name = { $name } (ডাউনলোড হচ্ছে)
vm-create-drivers-offer = দ্রুত ডিস্ক এবং নেটওয়ার্কিং এর জন্য Windows এর VirtIO ড্রাইভার প্রয়োজন।
vm-create-drivers-download = তাদের ডাউনলোড করুন
vm-create-drivers-downloading = লাইব্রেরিতে VirtIO ড্রাইভার ডাউনলোড করা হচ্ছে। তারা একটি দ্বিতীয় ড্রাইভ হিসাবে সংযুক্ত করা হয়.
vm-create-drivers-ready = VirtIO ড্রাইভারগুলি একটি দ্বিতীয় ড্রাইভ হিসাবে সংযুক্ত করা হয়।
vm-create-more-later = পিনিং, বিশাল পৃষ্ঠা, পাসথ্রু এবং ভাগ করা ফোল্ডারগুলি VM-এর হার্ডওয়্যার ট্যাবে উপস্থিত হয়ে গেলে।
vm-create-virtio-windows = Windows আপনি VirtIO ড্রাইভ ("লোড ড্রাইভার") থেকে ড্রাইভার লোড করার পরেই সেটআপ একটি VirtIO ডিস্ক দেখতে পায়।
vm-create-drives = CD/DVD ড্রাইভ: { $isos }
vm-create-review = { $name } তৈরি করবেন?
vm-create-confirm = ভিএম তৈরি করুন
vm-created = { $name } তৈরি করা হয়েছে

## ISO library

vm-lib-title = ISO লাইব্রেরি
vm-lib-setup-title = ISO লাইব্রেরি সেট আপ করুন
vm-lib-setup-hint = ইনস্টলার ইমেজ এবং GPU ROM একটি পুলের একটি ডেটাসেটে রাখা হয়।
vm-lib-need-pool = প্রথমে একটি পুল তৈরি করুন।
vm-lib-setup = সেট আপ করুন
vm-lib-setup-pool-hint = লাইব্রেরি হল এই পুলের ডেটাসেট vm-লাইব্রেরি।
vm-lib-ready = ISO লাইব্রেরি প্রস্তুত
vm-lib-images = { $count ->
    [0]ইনস্টলার ইমেজ
    [one]1 ইনস্টলার ছবি
   *[other]{ $count } ইনস্টলার ছবি
}
vm-lib-description = { $dataset } এ রাখা হয়েছে
vm-lib-empty = লাইব্রেরি খালি
vm-lib-empty-hint = এই কম্পিউটার থেকে একটি ISO আপলোড করুন বা এটির ঠিকানা দ্বারা একটি ডাউনলোড করুন৷
vm-lib-upload = আপলোড করুন ISO
vm-lib-download = ডাউনলোড করুন
vm-lib-download-title = একটি ISO ডাউনলোড করুন
vm-lib-url = ঠিকানা
vm-lib-file-name = হিসাবে সংরক্ষণ করুন
vm-lib-file-name-hint = অক্ষর, অঙ্ক, বিন্দু এবং ড্যাশ, .iso-এ শেষ।
vm-lib-sha = প্রত্যাশিত SHA-256 (ঐচ্ছিক)
vm-lib-sha-hint = ডাউনলোড পেজ থেকে। ছবি ভিন্ন হলে ডাউনলোড ব্যর্থ হয়।
vm-lib-progress = { $total } এর { $received }
vm-lib-verifying = SHA-256 পরীক্ষা করা হচ্ছে...
vm-lib-downloading = ডাউনলোড হচ্ছে
vm-lib-failed = ব্যর্থ
vm-lib-uploading = আপলোড হচ্ছে: { $total } এর { $sent }
vm-lib-uploaded = { $name } যোগ করা হয়েছে
vm-lib-upload-failed = { $name } যোগ করা হয়নি
vm-lib-iso-invalid-name = { $name } একটি .iso ফাইলের নাম নয় যা লাইব্রেরি গ্রহণ করে
vm-lib-rom-invalid-name = { $name } একটি .rom ফাইল নয়
vm-lib-source = থেকে
vm-lib-roms = { $count ->
    [0]GPU রম
    [one]1 GPU ROM
   *[other]{ $count } GPU ROM
}
vm-lib-roms-hint = পাস-থ্রু জিপিইউ-এর জন্য বিকল্প ROM (vBIOS) ফাইল যার প্রয়োজন একটি, 2 KiB থেকে 4 MiB।
vm-lib-roms-empty = রম ফাইল নেই
vm-lib-rom-upload = রম আপলোড করুন
vm-lib-remove-title = { $name } সরান?
vm-lib-remove-body = ফাইলটি লাইব্রেরি থেকে মুছে ফেলা হয়েছে।
vm-lib-remove-failed = ফাইলটি সরানো হয়নি

## System devices

devices-sys-title = সিস্টেম ডিভাইস
devices-sys-description = সার্ভার ভার্চুয়াল মেশিনে হার্ডওয়্যার দিতে পারে
devices-sys-save = পরবর্তী শুরুতে আবেদন করুন...
devices-sys-save-title = কিভাবে সার্ভার শুরু হয় পরিবর্তন?
devices-sys-saved = সংরক্ষিত এটি প্রয়োগ করতে সার্ভারটি পুনরায় চালু করুন।
devices-sys-restart = সার্ভার পুনরায় চালু হলে এই সেটিংস প্রযোজ্য।
devices-sys-status = ভার্চুয়ালাইজেশন
devices-sys-iommu-on = IOMMU চালু আছে
devices-sys-iommu-off = IOMMU বন্ধ
devices-sys-iommu-on-hint = { $count } IOMMU গ্রুপ। ডিভাইসের মাধ্যমে পাস করা যেতে পারে.
devices-sys-on = চালু
devices-sys-off = বন্ধ
devices-sys-cpu = প্রসেসর
devices-sys-kvm-on = হার্ডওয়্যার ভার্চুয়ালাইজেশন চালু আছে।
devices-sys-iommu-option = ভিএমকে এই সার্ভারের হার্ডওয়্যার সরাসরি ব্যবহার করতে দিন
devices-sys-iommu-option-hint = একটি VM কে একটি গ্রাফিক্স কার্ড বা কন্ট্রোলার দিতে হবে। ফার্মওয়্যারে VT-d (বা AMD-Vi) প্রয়োজন।
devices-sys-pci = PCI ডিভাইস
devices-sys-pci-hint = বুট করার সময় একটি ডিভাইসকে vfio-pci-তে আবদ্ধ করুন যাতে সার্ভারের নিজস্ব ড্রাইভার কখনই এটি নেয় না, যা বেশিরভাগ GPU-এর প্রয়োজন হয়। একটি গ্রুপের ডিভাইসগুলি একসাথে আবদ্ধ।
devices-sys-pci-none = কোনো PCI ডিভাইস তালিকাভুক্ত করা যাবে না।
devices-sys-group-together = { $count } ডিভাইস একসাথে আবদ্ধ
devices-sys-bind = বুট করার সময় vfio-pci-তে { $name } আবদ্ধ করুন
devices-sys-usb = USB ডিভাইস
devices-sys-usb-hint = একটি VM এর হার্ডওয়্যার ট্যাবে একক USB ডিভাইস দিন। একটি সম্পূর্ণ USB কন্ট্রোলার দিতে, এটি উপরে আবদ্ধ করুন।
devices-sys-isolate = CPU বিচ্ছিন্নতা
devices-sys-isolate-hint = সার্ভারের নিজস্ব কাজ বেছে নেওয়া সিপিইউ বন্ধ রাখুন, যাতে পিন করা VM গুলি বিঘ্নিত না হয়। সার্ভার বাকি রাখে।
devices-sys-isolated = CPUs { $cpus } রাখা হয় VM-এর জন্য; সার্ভার { $left } রাখে।
devices-sys-isolated-none = VM-এর জন্য কোনো CPU রাখা হয় না।
devices-sys-advanced = উন্নত
devices-sys-acs = ACS ওভাররাইড
devices-sys-acs-warning = IOMMU গ্রুপগুলিকে বিভক্ত করে যা বোর্ড একত্রে রাখে। এটি ডিভাইসগুলির মধ্যে বিচ্ছিন্নতাকে দুর্বল করে: একটি VM সার্ভারের সাথে থাকা ডিভাইসগুলির মেমরিতে পৌঁছাতে পারে। আপনি যদি বুঝতে এবং গ্রহণ করেন তবেই এটি ব্যবহার করুন।
devices-sys-acs-hint = শুধুমাত্র তখনই ব্যবহার করুন যখন আপনি যে ডিভাইসের মধ্য দিয়ে যেতে চান সার্ভারের প্রয়োজনীয় কিছুর সাথে একটি গ্রুপ শেয়ার করে।
devices-sys-acs-unsupported = উপলব্ধ নয়: সার্ভারের কার্নেলে ACS ওভাররাইড প্যাচ অন্তর্ভুক্ত নেই।

workloads-title = অ্যাপস এবং ভার্চুয়াল মেশিন
workloads-summary = { $appsTotal } অ্যাপের { $apps } এবং { $vmsTotal } VM-এর মধ্যে { $vms } চলছে
overview-vms = ভার্চুয়াল মেশিন
overview-vms-summary = { $vmsTotal } এর মধ্যে { $vms } চলছে
weekday-0 = সোমবার
weekday-1 = মঙ্গলবার
weekday-2 = বুধবার
weekday-3 = বৃহস্পতিবার
weekday-4 = শুক্রবার
weekday-5 = শনিবার
weekday-6 = রবিবার
vm-bus-short-virtio = VirtIO
vm-bus-short-sata = SATA
vm-bus-short-scsi = VirtIO SCSI

## Progress of VM operations
step-changing = পরিবর্তন হচ্ছে...
step-start = শুরু হচ্ছে...
step-shutdown = অতিথিকে বন্ধ করতে বলা হচ্ছে...
step-force-off = এটি বন্ধ করা হচ্ছে...
step-reboot = রিস্টার্ট হচ্ছে...
step-reset = রিসেট করা হচ্ছে...
step-pause = বিরাম দেওয়া হচ্ছে...
step-resume = আবার শুরু হচ্ছে...
step-deleting = মুছে ফেলা হচ্ছে...
step-snapshotting = একটি স্ন্যাপশট নেওয়া হচ্ছে...
step-restoring = স্ন্যাপশটে ফিরে যাচ্ছি...
step-copying = অনুলিপি করা হচ্ছে...
step-writing = বুট সেটিংস লেখা হচ্ছে...
step-signing = কার্নেল ইমেজ পুনর্নির্মাণ এবং স্বাক্ষর করা হচ্ছে...
vm-confirm-shutdown = শাট ডাউন { $name }?
vm-confirm-reboot = { $name } পুনরায় আরম্ভ করবেন?
vm-confirm-pause = বিরতি { $name }?
vm-confirm-body = গেস্ট সিস্টেমকে এটি নিজেই করতে বলা হয়, যেন এর পাওয়ার বোতাম টিপানো হয়েছে।
vms-machines-heading = মেশিন
vms-library-line = { $count ->
    [one]1 ইনস্টলার ছবি
   *[other]{ $count } ইনস্টলার ছবি
}· { $free } বিনামূল্যে
vm-os-on-pool = { $os } পুলে { $pool }
vm-logs-title = লগ
vm-logs-hint = ভার্চুয়ালাইজেশন পরিষেবা থেকে প্রযুক্তিগত লগ, সর্বশেষ সর্বশেষ।
vm-create-choose = চালিয়ে যেতে একটি বেছে নিন।
vm-cpu-count = ভার্চুয়াল সিপিইউ
vm-cpu-topology = সকেট, কোর এবং থ্রেড
vm-settings-stop-first = প্রথমে ভিএম বন্ধ করুন।
vm-settings-delete-type = নিশ্চিত করতে { $name } টাইপ করুন
vm-snap-stop-to-roll-back = স্ন্যাপশটে ফিরে যেতে VM বন্ধ করুন।
vm-lib-download-from = ঠিকানা থেকে ডাউনলোড করুন...
vm-lib-details = বিবরণ
vm-lib-in-use = { $vms } দ্বারা ব্যবহৃত; এটি মুছে ফেলার জন্য প্রথমে সেখানে এটি সরান
vm-lib-retry = আবার চেষ্টা করুন
vm-lib-retry-failed = { $name } আবার ডাউনলোড করা যায়নি
vm-lib-failed-unknown = কোনো কারণ ছাড়াই ডাউনলোড বন্ধ হয়ে গেছে।
devices-sys-screen-title = ভিএম-এ সার্ভারের নিজস্ব গ্রাফিক্স দেবেন?
devices-sys-screen-warning = পুনরায় চালু করার পরে সার্ভারের স্ক্রিন কালো থাকবে। শুধুমাত্র এই ড্যাশবোর্ড থেকে এটি পরিচালনা করুন।
devices-sys-screen-confirm = যেভাবেই হোক বাঁধুন

## Review fixes
vm-pci-console-confirm = এই VM চলাকালীন সার্ভারের নিজস্ব স্ক্রীন অন্ধকার থাকে
vm-pci-console-confirm-hint = আপনার বেছে নেওয়া একটি ডিভাইস সার্ভারের স্ক্রীন দেখায়। VM চলাকালীন এই ড্যাশবোর্ড থেকে সার্ভার পরিচালনা করুন।
vms-foreign-title = { $count ->
    [one]অন্য কোথাও থেকে { $pool } এ একটি VM
   *[other]অন্য জায়গা থেকে { $pool } এ { $count } VM
}
vms-foreign-hint = { $vms } আপনি সেগুলি আমদানি না করা পর্যন্ত সেগুলি ব্যবহার করা হয় না: { $reason }
vms-foreign-import = আমদানি...
vms-foreign-import-title = { $pool } এ VM আমদানি করবেন?
vms-foreign-imported = VM আমদানি করা হয়েছে
step-importing-vms = আমদানি করা হচ্ছে...

smart-intro = স্মার্ট পুল আপনাকে প্রতিটি ফোল্ডারের জন্য সুরক্ষা বেছে নিতে দেয়। ক্লাসিক পুল একটি লেআউট ব্যবহার করে।
smart-safe = নিরাপদ
smart-superSafe = সুপার নিরাপদ
smart-fast = দ্রুত
smart-safe-help = দুটি কপি বিভিন্ন ডিস্কে রাখে। উভয় কপি সুস্থ থাকলে, ফাইলগুলি একটি ডিস্ক ব্যর্থ হওয়া থেকে বাঁচতে পারে।
smart-superSafe-help = তিনটি কপি বিভিন্ন ডিস্কে রাখে। সমস্ত কপি সুস্থ থাকলে, ফাইল দুটি ডিস্ক ব্যর্থ হওয়া থেকে বাঁচতে পারে।
smart-fast-help = কোনো সুরক্ষা নেই। একটি ব্যর্থ ডিস্ক আপনাকে প্রতিটি দ্রুত ফোল্ডার খরচ করতে পারে।
