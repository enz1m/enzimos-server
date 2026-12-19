# enzimOS Server web UI, English.

app-name = enzimOS Server

## Sign-in and setup

setup-title = Siapkan server ini
setup-intro = Buat akun administrator. Kode pengaturan ditampilkan pada monitor yang terhubung ke server.
setup-code = Kode pengaturan
setup-name = Nama Pengguna
setup-name-hint = Huruf kecil, angka, - dan _
setup-password = Kata Sandi
setup-password-hint = Setidaknya 12 karakter
setup-password-confirm = Ulangi kata sandinya
setup-submit = Buat administrator
setup-passwords-differ = Kata sandinya berbeda.
login-title = Masuk ke { $server }
login-name = Nama Pengguna
login-password = Kata Sandi
login-submit = Masuk
login-code-title = Masukkan kode autentikator Anda
login-code-intro = Buka aplikasi autentikator Anda dan masukkan kode untuk { $server }.
login-code = Kode enam digit atau kode pemulihan
login-code-submit = Lanjutkan
login-back = Kembali
sign-out = Keluar

## Errors, by API error code

error-wrong-credentials = Nama atau kata sandi salah.
error-wrong-code = Kode salah.
error-too-many-attempts = Terlalu banyak upaya. Coba lagi dalam { $seconds } detik.
error-sign-in-expired = Itu memakan waktu terlalu lama. Masuk lagi.
error-password-too-short = Gunakan setidaknya 12 karakter.
error-invalid-name = Gunakan huruf kecil, angka, - dan _, dimulai dengan huruf.
error-forbidden = Kode itu bukan yang ada di layar server.
error-already-set-up = Server ini sudah memiliki administrator. Masuk saja.
error-unreachable = Server tidak menjawab.
error-generic = Ada yang tidak beres ({ $code }).

## Navigation

nav-overview = Ringkasan
nav-notifications = Notifikasi
nav-group-system = Sistem

## Overview

overview-title = Ringkasan
overview-subtitle = { $server } · berlari untuk { $uptime }
stat-cpu = Prosesor
stat-cpu-detail = { $count ->
    [one]1 inti
   *[other]{ $count } inti
}· memuat { $load }
stat-memory = Ingatan
stat-memory-detail = { $used } dari { $total }
stat-network = Jaringan
stat-network-value = ↓ { $down }/dtk
stat-network-detail = ↑ { $up }/dtk terkirim
stat-uptime = Berlari untuk
stat-storage = Penyimpanan
stat-storage-detail = { $used } dari { $size } masuk{ $count ->
    [one]satu kolam
   *[other]{ $count } kolam
}
stat-storage-none = Belum ada kolam
overview-apps = Aplikasi
overview-apps-all = Semua aplikasi
overview-app-open = Buka { $name }
overview-app-start = Mulai { $name }
overview-app-stop = Hentikan { $name }
overview-pools = Kolam renang
overview-pools-all = Kelola kolam
overview-pool-free = { $free } bebas dari { $size }
overview-disks-all = Semua disk
overview-disks-summary = { $count ->
    [one]Satu disk
   *[other]{ $count } disk
}, { $healthy } sehat
overview-disks-fine = Tidak ada disk yang memerlukan perhatian
disks-title = Disk
disks-description = Setiap disk di server ini dan apa yang dilaporkan SMART tentangnya.
disks-empty = Tidak ada disk yang ditemukan.
disks-unavailable = Detail disk tidak tersedia saat ini.
disk-subtitle = { $device } · { $size } { $transport } { $kind }{ $temperature ->
    [none] {""}
   *[other]{" "}· { $temperature } °C
}
disk-kind-hdd = hard disk
disk-kind-ssd = SSD
health-good = Sehat
health-attention = Perlu perhatian
health-failing = Kegagalan
health-unknown = Tidak ada data SMART
notifications-title = Notifikasi
notifications-empty = Tidak ada yang baru. Peringatan disk dan kejadian lainnya muncul di sini.
notifications-mark-read = Tandai semua sebagai telah dibaca
notification-unread = Belum dibaca

## Durations

uptime-days = { $days ->
    [one]1 hari
   *[other]{ $days } hari
}, { $hours ->
    [one]1 jam
   *[other]{ $hours } jam
}
uptime-hours = { $hours ->
    [one]1 jam
   *[other]{ $hours } jam
}, { $minutes } mnt
uptime-minutes = { $minutes } menit

## Common

cancel = Batal
close = Tutup
loading = Memuat…
name-hint = Huruf kecil, angka, - dan _
name-invalid = Mulailah dengan huruf kecil; lalu gunakan huruf kecil, angka, - dan _.

## Storage and users navigation

nav-group-storage = Penyimpanan
nav-disks = Disk
pools-view = Tampilkan
pools-tab = Kolam ({ $count })
disks-tab = Disk ({ $count })
nav-pools = Kolam renang
nav-shares = Bagikan
nav-snapshots = Jepretan
nav-import = Impor
nav-files = Berkas
nav-users = Pengguna
storage-unavailable = Informasi penyimpanan tidak tersedia

## Reviewing a change

change-review = Tinjauan
change-back = Kembali
change-planning = Memeriksa disk…
change-running = Bekerja…
change-review-again = Tinjau lagi
change-failed-unchanged = Tidak ada yang berubah. Tinjau lagi untuk melihat apa yang ditemukan server sekarang.
change-failed-partial = Perubahan telah dimulai dan mungkin belum selesai. Periksa disk, lalu tinjau lagi.
change-failed-unknown = Perubahan itu belum selesai. Periksa hasilnya, lalu tinjau kembali.
step-checking-disks = Memeriksa apakah disk tersebut adalah disk yang Anda ulas…
step-creating = Membuat…
step-importing = Mengimpor hanya-baca…
step-mounting = Memasang hanya-baca…
step-merging = Menggabungkan folder…
step-sharing = Membagikan…
step-unsharing = Menghentikan pembagian…
step-unmounting = Melepas…
step-configuring = Mengonfigurasi…
step-erasing = Menghapus disk paritas…
step-formatting = Memformat…
step-syncing = Menghitung paritas; ini bisa memakan waktu berjam-jam pada disk besar…
step-replacing = Mengganti…
step-resilvering = Menyalin data ke disk baru; ini bisa memakan waktu berjam-jam…
step-balancing = Mencerminkan semuanya lagi…
step-replace-format = Memformat disk baru…
step-replace-rebuild = Membangun kembali file dari paritas; ini bisa memakan waktu berjam-jam…
step-replace-check = Memeriksa file yang dibangun kembali…
step-replace-sync = Memperbarui paritas…
plan-erases = Segala sesuatu di disk ini akan terhapus. Periksa apakah nomor serinya cocok dengan disk yang ingin Anda gunakan.
plan-erases-parity = Paritas Unraid lama di { $serial } dihapus. File pada disk data tidak disentuh. Periksa apakah nomor serinya cocok dengan disk yang ingin Anda gunakan.
plan-erases-replace = Segala sesuatu di { $serial } terhapus. Disk yang digantikannya tidak ditulisi.
plan-erases-disk = Menghapus akan menghapus tabel partisi dan tanda tangan sistem file di { $disk } sehingga disk dapat digunakan kembali. Filenya tidak dapat dibuka lagi, dan hal ini tidak dapat dibatalkan; data itu sendiri mungkin masih dapat dipulihkan. Periksa apakah { $disk } adalah disk yang ingin Anda hapus.
plan-from-parity = Paritas terakhir diperbarui { $when }. Perubahan pada file di { $serial } sejak itu akan hilang.
plan-replaces = Menggantikan
plan-replacement = Disk baru
plan-old-missing = missing
plan-old-missing-disk = Disknya hilang
plan-from-parity-never = Paritas belum diperbarui, sehingga semua file tidak dapat dibuat ulang.
plan-from-parity-failed = Pembaruan paritas terakhir gagal, sehingga perubahan terbaru mungkin juga hilang.
plan-replace-encrypted = Disk baru juga dienkripsi. Array masih terbuka dengan frasa sandi Unraid yang sama.
plan-name = Nama
plan-layout = Tata Letak
plan-layout-value = { $layout } ({ $kind })
plan-step-zfs-import = Impor kumpulan hanya-baca
plan-step-zfs-mount = Buka sistem filenya hanya-baca; yang terenkripsi tetap terkunci
plan-step-share-folders = Bagikan setiap folder tingkat atas hanya untuk dibaca
plan-step-unraid-mount = Buka setiap disk data hanya-baca
plan-step-unraid-merge = Gabungkan setiap folder di seluruh disk menjadi satu tampilan
plan-step-lvm-activate = Buka grup volume dan jadikan setiap volume hanya bisa dibaca
plan-step-lvm-mount = Buka sistem file setiap volume hanya untuk dibaca; Disk VM melalui perangkat loop baca-saja
plan-step-parity-untouched = Biarkan disk paritas tidak tersentuh
plan-step-unshare = Berhenti membagikan foldernya
plan-step-unmount = Tutup disk; tidak ada yang berubah pada mereka
plan-step-array-mount = Buka setiap disk data baca-tulis, di setiap permulaan
plan-step-array-merge = Gabungkan disk menjadi satu kumpulan; file baru masuk ke disk dengan ruang kosong paling banyak
plan-step-array-shares = Bagikan setiap folder tingkat atas
plan-step-parity-erase = Hapus disk paritas lama
plan-step-parity-format = Format untuk paritas SnapRAID
plan-step-parity-config = Lindungi setiap disk data dengan itu
plan-step-parity-sync = Hitung paritasnya sekarang, lalu hitung lagi setiap malam
plan-step-replace-zfs = Tambahkan disk baru sebagai pengganti disk lama
plan-step-replace-resilver = Salin data ke dalamnya dari disk lain. Sampai ini selesai, kumpulan tidak memiliki salinan kedua, jadi tetap sambungkan disk lainnya
plan-step-replace-btrfs = Salin data ke disk baru dari disk lainnya
plan-step-replace-balance = Pastikan semuanya dicerminkan lagi
plan-step-replace-format = Format disk baru sebagai pengganti disk lama
plan-step-replace-rebuild = Bangun kembali file-filenya dari paritas
plan-step-replace-check = Periksa file yang dibangun kembali terhadap paritas
plan-step-replace-sync = Perbarui paritasnya
plan-adopts = Menulis ke disk ini membuat paritas Unraid menjadi ketinggalan jaman. Array tidak memiliki paritas sampai Anda mengaturnya di sini. Disk dapat kembali ke Unraid nanti, tetapi Unraid harus membangun kembali paritasnya.
plan-writes-nothing = Tidak ada yang ditulis ke disk ini. Anda dapat mengembalikannya ke sistem asalnya kapan saja.
plan-keeps-files = File-file tersebut tetap berada di tempatnya; hanya bagiannya yang habis.
plan-capacity = Ruang yang dapat digunakan
plan-path = Lokasi
plan-disks = { $count ->
    [one]1 disk
   *[other]{ $count } disk
}
plan-untouched = { $count ->
    [one]Dibiarkan tidak tersentuh
   *[other]Tidak tersentuh ({ $count })
}
plan-commands = Perintah

## Disks

disks-page-title = Disk
disks-page-description = Setiap disk di server dan apa yang ada di dalamnya. Disk dengan data lama hanya ditulis ketika Anda menghapusnya.
disks-unused-title = Siap untuk kolam
disks-unused-description = Disk kosong, siap untuk kumpulan baru.
disks-in-use-title = Sedang digunakan
disks-foreign-title = Tidak digunakan, dengan data lama
disks-foreign-description = Impor kumpulan atau disk untuk membuka filenya hanya-baca, atau hapus disk untuk menggunakannya dalam kumpulan. Tidak ada apa pun di sini yang tertulis kecuali Anda menghapusnya.
disk-identity-shared = Identitasnya tidak unik (namespace atau jalur kedua), sehingga tidak dapat dihapus atau digunakan dalam kumpulan
disk-line = { $device } · { $size } · { $transport }
disk-unnamed = Disk tanpa nama
disk-erase = Hapus diska…
disk-erase-why = Hapus disk ini
disk-erase-hint = Itu masih menyimpan data lama. Menghapus menghapus tabel partisi dan tanda tangan sistem file sehingga disk dapat digunakan kembali.
disk-erase-title = Hapus { $disk }?
disk-erase-confirm = Hapus disk
disk-erase-done = { $disk } terhapus
role-empty = Tidak digunakan
role-system = Sistem
role-pool = Kolam { $pool }
role-zfs = Kumpulan ZFS { $pool }
role-unraid-data = Data yang belum diserbu · { $filesystem }
role-unraid-data-encrypted = Data yang belum dicuri · terenkripsi { $filesystem }
role-unraid-data-locked = Data yang belum dicuri · dienkripsi
role-unraid-parity = Paritas yang tidak terselesaikan
role-unraid-flash = Lampu kilat yang tidak menyala
role-proxmox = LVM Proxmox
role-plain = { $filesystem }
role-plain-labelled = { $filesystem } “{ $label }”
role-unknown = Tidak Diketahui
role-in-use = Sedang digunakan
role-note-zfs-host = Terakhir digunakan oleh { $host }

## Pools

pools-title = Kolam renang
pools-description = Kumpulan klasik menggabungkan disk menggunakan satu tata letak. Simpan cadangan file Anda secara terpisah.
pools-new = Kolam baru
pools-none = Belum ada kolam
pools-none-hint = { $count ->
    [one]1 disk yang tidak digunakan siap untuk dikumpulkan.
   *[other]{ $count } disk yang tidak digunakan siap untuk dikumpulkan.
}
pools-none-no-disks = Tambahkan disk kosong, atau hapus disk dengan data lama di bawah Disk, untuk membuat kumpulan.
pool-summary = { $kind } · { $layout } · { $disks ->
    [one] 1 disk
   *[other] { $disks } disk
}
pool-usage = { $used } dari { $size } digunakan
pool-name = Nama
pool-filesystem = Sistem Berkas
pool-layout = Tata Letak
pool-disks = { $count ->
    [one]Disk
   *[other]Disk (setidaknya { $count })
}
pool-create-confirm = { $count ->
    [one]Hapus 1 disk dan buat
   *[other]Hapus disk { $count } dan buat
}
pool-created = Kumpulan { $name } dibuat
pool-review-title = { $count ->
    [one]Hapus 1 disk dan buat “{ $name }”?
   *[other]Hapus disk { $count } dan buat “{ $name }”?
}
kind-zfs = ZFS
kind-btrfs = btrfs
kind-array = Array yang diadopsi
layout-independent = Tidak ada paritas
layout-snapraid = paritas SnapRAID
array-no-parity = Tidak ada paritas
array-no-parity-hint = Jika disk rusak, file di dalamnya akan hilang. Disk paritas lama tidak digunakan.
array-unprotected = Tak terlindung
array-parity-setup = Siapkan paritas…
array-parity-snapraid = Dilindungi oleh paritas SnapRAID
array-parity-synced = Paritas terakhir diperbarui { $when }
array-parity-not-synced = Paritas belum dihitung
array-parity-title = Siapkan paritas untuk { $name }
array-parity-intro = SnapRAID menyimpan paritas pada disk paritas lama dan memperbaruinya setiap malam. Jika salah satu disk gagal, ia dapat membangun kembali file seperti pada pembaruan terakhir; perubahan sejak saat itu tidak dilindungi. Paritas Unraid pada disk itu terhapus.
array-parity-review = Hapus disk paritas dan atur SnapRAID?
array-parity-confirm = Hapus dan atur paritas
array-parity-done = { $name } dilindungi oleh paritas SnapRAID
pool-locked = Disk terenkripsi terkunci
pool-locked-hint = Disk terkunci setiap kali restart. Sampai Anda membuka kuncinya, file, pembagian, dan pemeriksaan terjadwal di { $name } tidak tersedia.
pool-unlock = Membuka kunci…
pool-unlock-title = Buka kunci { $name }
pool-unlock-body = Masukkan frasa sandi yang Anda gunakan untuk memulai array di Unraid. Itu tidak disimpan.
pool-unlock-confirm = Buka Kunci
pool-disk-missing-title = Disk hilang · { $serial }
pool-disk-missing = Hilang: tidak terhubung atau tidak terdeteksi.
pool-disk-risk = { $name } tidak memiliki salinan kedua sampai diganti.
pool-disk-risk-array = File { $name } tidak tersedia sampai diganti; file-filenya dibangun kembali dari paritas.
pool-size-locked = Ukuran ditampilkan setelah membuka kunci
pool-checks = Cek
import-adopt-incomplete-title = Tidak semua disk array ada di sini
pool-replace = Mengganti…
pool-replace-title = Ganti disk di { $name }
pool-replace-intro = { $old } akan diganti. Kumpulan menyalin datanya ke disk baru dari disk lain.
pool-replace-intro-array = { $old } akan diganti. File-filenya dibangun kembali ke disk baru dari paritas.
pool-replace-with = Ganti dengan
pool-replace-no-disk = Hubungkan disk kosong setidaknya sebesar disk penggantinya.
pool-replace-review = Hapus disk baru dan ganti?
pool-replace-confirm = Hapus dan ganti
pool-replaced = Disk di { $name } diganti
pool-degraded-unprotected = Ada disk yang hilang
pool-degraded-unprotected-hint = Kumpulan ini tidak menyimpan salinan atau paritas, sehingga disk tidak dapat dibuat ulang. Hubungkan kembali untuk mencapai file-nya.
check-scrub = Menggosok
check-sync = Pembaruan paritas
check-schedule = { $check } jadwal
check-schedule-daily = Sehari-hari
check-schedule-weekly = Mingguan
check-schedule-monthly = Bulanan
check-schedule-off = Mati
check-schedule-saved = Jadwal disimpan
check-now = Periksa sekarang
check-started = Dimulai. Itu terus berjalan di latar belakang.
check-running = Berlari…
check-never = Belum dijalankan
check-next = selanjutnya { $when }
check-due-now = jatuh tempo sekarang
check-due-days = in { $days ->
    [one]1 hari
   *[other]{ $days } hari
}
check-last-ok = Terakhir dijalankan { $when }: tidak ada masalah
check-last-repaired = Terakhir dijalankan { $when }: data yang rusak diperbaiki
check-last-failed = Terakhir dijalankan { $when }: gagal
check-failed = Gagal
check-repaired = Diperbaiki
layout-single = Disk tunggal
layout-mirror = Cermin
layout-raidz1 = RAIDZ1
layout-raidz2 = RAIDZ2
layout-single-hint = Tidak ada redundansi: jika disk gagal, file-filenya akan hilang.
layout-mirror-hint = Setiap disk menyimpan salinan lengkap. Bertahan dari semua kecuali satu disk yang gagal.
layout-raidz1-hint = Paritas setara dengan satu disk. Bertahan pada satu disk yang gagal.
layout-raidz2-hint = Paritas senilai dua disk. Bertahan dari dua disk yang gagal.
health-pool-online = Sehat
health-pool-degraded = Terdegradasi
health-pool-faulted = Salah
health-pool-unavailable = Tidak Tersedia
health-pool-locked = Terkunci
dataset-new = Kumpulan data baru
dataset-new-in = Kumpulan data baru di { $pool }
dataset-name = Nama
dataset-hint = Kumpulan data adalah folder dengan cuplikannya sendiri, seperti media atau foto.
dataset-create-confirm = Buat
dataset-created = Kumpulan data { $name } dibuat

## Shares

shares-title = Bagikan
shares-description = Folder yang dibuka orang dari komputer mereka di \\{ $server }. Orang-orang masuk dengan akun server mereka, kecuali suatu bagian terbuka untuk siapa pun. Saham bertanda NFS juga dapat dibuka dari komputer yang Anda daftarkan.
shares-new = Bagian baru
shares-none = Belum ada yang dibagikan
shares-none-hint = Bagikan kumpulan data sehingga orang dapat membukanya dari komputer mereka.
shares-none-no-datasets = Buat kumpulan dan kumpulan data terlebih dahulu.
share-name = Nama
share-name-hint = Nama yang dilihat orang di jaringan.
share-dataset = Kumpulan data
share-access = Siapa yang bisa membukanya
share-access-for = Akses untuk { $user }
access-none = Tidak ada akses
access-read = Baca
access-write = Membaca dan menulis
share-nobody = Belum ada siapa pun
share-anyone = Siapa pun di jaringan
share-anyone-badge = Siapa pun
share-anyone-summary-read = siapa pun dapat melihat
share-anyone-summary-write = siapa pun dapat mengedit
share-anyone-warning-read = Siapa pun di jaringan Anda dapat membuka dan menyalin file-file ini tanpa kata sandi. Beberapa PC Windows menolak pembagian tanpa kata sandi; kata sandi berbagi masih berfungsi di sana.
share-anyone-warning-write = Siapapun di jaringan Anda dapat mengubah atau menghapus file-file ini tanpa kata sandi, termasuk telepon pengunjung. Snapshot memungkinkan Anda mendapatkan kembali file.
plan-guest-read = Siapa pun di jaringan Anda dapat membaca share ini tanpa kata sandi.
plan-guest-write = Siapa pun di jaringan Anda dapat mengubah dan menghapus file di share ini tanpa kata sandi.
share-access-summary-read = { $user } dapat melihat
share-access-summary-write = { $user } dapat mengedit
share-read-only = Hanya Baca
share-edit = Bagikan { $name }
share-save = Simpan
share-saved = Bagikan { $name } disimpan
share-remove = Berhenti berbagi
share-remove-title = Berhenti berbagi { $name }?
share-removed = { $name } tidak lagi dibagikan
share-tm = Gunakan untuk pencadangan Time Machine
share-tm-badge = Mesin Waktu
share-tm-no-writer = Berikan setidaknya satu orang Baca dan tulis sehingga mereka dapat membuat cadangan.
share-tm-hint = Mac di jaringan Anda menemukan bagian ini di pengaturan Time Machine. Orang yang dapat mengedit berbagi ini dapat mencadangkannya dan dapat melihat cadangan satu sama lain, jadi aktifkan Enkripsi cadangan di setiap Mac.
share-tm-limit = Ruang untuk semua cadangan (GB)
share-tm-limit-hint = Biarkan kosong untuk menggunakan seluruh bagian. Time Machine menghapus cadangan lama jika sudah penuh.
share-tm-limit-invalid = Gunakan bilangan bulat minimal 10, atau biarkan kosong
share-nfs = Bagikan juga melalui NFS
share-nfs-badge = NFS
share-nfs-summary = NFS: { $clients }
share-nfs-clients = Komputer yang mungkin memasangnya
share-nfs-clients-hint = Satu atau lebih alamat dipisahkan dengan spasi. 192.168.1.0/24 berarti setiap perangkat dari 192.168.1.1 hingga 192.168.1.254.
share-nfs-clients-invalid = Gunakan alamat atau jaringan seperti 192.168.1.20 atau 192.168.1.0/24. Berbagi dengan setiap alamat di internet tidak diperbolehkan.
share-nfs-read-only = Hanya baca di NFS
share-nfs-warning = NFS tidak memiliki kata sandi dan mengabaikan orang-orang yang tercantum di atas. Setiap perangkat di alamat ini, termasuk tamu di Wi-Fi Anda, dapat membuka share dan mengubah filenya kecuali Read-only over NFS aktif. File yang ditulis di NFS adalah milik grup berbagi, bukan milik seseorang.
share-nfs-mount = Di komputer Linux, pasang dengan:
## Snapshots

snapshots-title = Jepretan
snapshots-description = Snapshot menyimpan versi kumpulan data sebelumnya, sehingga file yang dihapus atau diubah dapat dikembalikan.
snapshots-dataset = Kumpulan data
snapshots-no-datasets = Buat kumpulan data untuk mengambil cuplikannya.
snapshots-schedule = Jadwal
snapshots-schedule-hint = Diambil secara otomatis pada jam dan hari lokal server; yang tertua akan dihapus jika jumlahnya lebih dari yang Anda simpan.
snapshots-schedule-for = Cuplikan { $dataset }
snapshots-change = Mengubah
snapshots-off = Tidak ada snapshot otomatis
snapshots-keep-hint = Berapa banyak masing-masing yang harus disimpan. 0 mematikan jenis itu dan menghapus snapshot otomatisnya.
snapshots-save = Simpan
snapshots-saved = Jadwal disimpan
snapshots-list = { $count ->
    [one]1 cuplikan
   *[other]{ $count } cuplikan
}
snapshots-none = Belum ada cuplikan
snapshots-latest = Menampilkan { $count } terbaru
snapshots-unavailable = Snapshot tidak tersedia
keep-hourly = { $count } setiap jam
keep-daily = { $count } setiap hari
keep-weekly = { $count } setiap minggu
keep-monthly = { $count } bulanan
kind-label-hourly = Per jam
kind-label-daily = Sehari-hari
kind-label-weekly = Mingguan
kind-label-monthly = Bulanan
snapshot-manual = petunjuk
snapshot-take = Ambil cuplikan
snapshot-take-confirm = Ambil cuplikan
snapshot-name = Nama
snapshot-name-hint = Seperti sebelum pembersihan. Snapshot manual tidak pernah dihapus secara otomatis.
snapshot-taken = Cuplikan { $name } diambil

## Import

import-title = Impor disk
import-description = Disk dari Unraid, TrueNAS atau Proxmox. Mengimpor read-only tidak mengubah apa pun, sehingga Anda dapat mengembalikannya ke sistem lama kapan saja. Array Unraid juga dapat diadopsi, sehingga Anda dapat menulisnya di sini.
import-none = Tidak ada yang perlu diimpor
import-none-hint = Hubungkan disk dari sistem lain dan disk tersebut muncul di sini.
import-unraid-found = Batalkan serangan array { $name }
import-lvm-found = Penyimpanan proxmox { $name } (LVM)
import-zfs-found = Kumpulan ZFS { $name }
import-counts = { $data ->
    [one]1 disk data
   *[other]{ $data } disk data
}{ $missing ->
    [0] {""}
   *[other]{" ("}{ $missing } hilang{")"}
}{ $untouched ->
    [0] {""}
    [one]{" · 1 disk paritas"}
   *[other]{" · "}{ $untouched } disk paritas
}{ $gone ->
    [0] {""}
    [one]{" · 1 disk paritas (tidak terhubung)"}
   *[other]{" · "}{ $gone } disk paritas (tidak terhubung)
}
import-untouched = Dibiarkan tidak tersentuh
import-read-only = Hanya Baca
import-shared-as = Dibagikan hanya-baca sebagai { $shares }
import-show = Impor hanya-baca
import-show-title = Impor { $name } hanya baca?
import-shown = { $name } mengimpor hanya-baca
import-release = Berhenti mengimpor
import-release-title = Berhenti mengimpor { $name }?
import-released = { $name } tidak lagi diimpor
import-note-last-used-by = Terakhir digunakan oleh { $value }
import-note-parity-untouched = Mengimpor read-only membuat disk paritas tidak tersentuh, sehingga array tetap valid untuk Unraid.
import-note-flash-shares = Flash drive mencantumkan bagian { $value }.
import-note-incomplete = Tidak semua disk kumpulan terhubung.
import-note-pool-state = ZFS melaporkan kumpulan sebagai { $value }.
import-note-unsupported-features = Kumpulan ini menggunakan fitur ZFS yang belum didukung server ini.
import-note-name-taken = Server ini sudah memiliki kumpulan bernama { $value }.
import-note-zfs-status = { $value }
import-note-lvm-volumes = Setiap volume menjadi bagian baca-sajanya sendiri: root adalah sistem Proxmox itu sendiri, dan ada satu volume untuk setiap VM atau disk kontainer. Nomor di vm-101 adalah ID VM di Proxmox; part2 adalah partisi kedua.
import-note-system-pool = Ini adalah disk sistem TrueNAS sendiri, bukan file Anda. File Anda ada di kumpulan lain, jadi biasanya Anda tidak perlu mengimpor yang ini.
import-note-missing-disks = Hilang dari array: { $value }
import-adopt = Mengadopsi baca-tulis…
import-adopt-title = Mengadopsi { $name } baca-tulis
import-adopt-intro = Tidak seperti impor hanya-baca, server ini menulis ke array: disk datanya menjadi satu kumpulan dan setiap folder tingkat atas menjadi berbagi. File-file tersebut tetap berada di tempatnya. Tidak ada paritas sampai Anda mengaturnya.
import-adopt-unwell = { $disks } { $count ->
    [one] melaporkan kesalahan.
   *[other] melaporkan kesalahan.
} Tanpa paritas, disk yang gagal akan kehilangan berkas di dalamnya. Salin terlebih dahulu ke tempat lain, atau atur paritas segera setelah diadopsi.
import-adopt-review = Adopsi array sebagai { $name }?
import-adopt-confirm = Mengambil
import-adopted = Array sekarang menjadi kumpulan { $name }
import-missing = Hilang
import-not-connected = Tidak terhubung
import-dataset-locked = Terenkripsi · terkunci. File-filenya tidak ditampilkan sampai Anda membukanya.
import-dataset-locked-children = Terenkripsi · terkunci. File-filenya dan{ $children ->
    [one]kumpulan data di dalamnya
   *[other]{ $children } kumpulan data di dalamnya
}tidak ditampilkan sampai Anda membukanya.
import-dataset-unlock = Membuka kunci…
import-dataset-unlock-title = Buka kunci { $name }
import-dataset-unlock-passphrase = Masukkan frasa sandi yang Anda tetapkan untuk kumpulan data ini. File-filenya menjadi share read-only; tidak ada perubahan pada disk. Frasa sandi tidak disimpan, jadi Anda akan memasukkannya lagi setelah server dimulai ulang.
import-dataset-unlock-key = Kumpulan data ini menggunakan kunci yang dihasilkan. Pilih file kunci yang Anda ekspor dari TrueNAS (Kumpulan Data › Ekspor Kunci), atau tempel kunci (64 karakter, 0–9 dan a–f). File-filenya menjadi share read-only; tidak ada perubahan pada disk. Kuncinya tidak disimpan, jadi Anda akan memasukkannya lagi setelah server dimulai ulang.
unlock-key = Kunci
unlock-key-file = Pilih file kunci…
unlock-key-file-wrong = File ini tidak memiliki kunci untuk { $name }.
unlock-key-file-unreadable = File ini bukan file kunci TrueNAS.
unlock-key-file-chosen = Dari { $name }
unlock-key-hint = 64 karakter, 0–9 dan a–f
unlock-dataset-passphrase-hint = Peka huruf besar-kecil, minimal 8 karakter
import-system-badge = sistem TrueNAS
import-missing-parity = Disk paritas, tidak terhubung. Mengimpor atau mengadopsi tidak memerlukannya.
import-unusable = Tidak dapat digunakan
import-missing-missing = Dinamakan dalam konfigurasi array tetapi tidak terhubung.
import-missing-zfs = Memegang ZFS, yang tidak dapat digunakan oleh array yang diadopsi.
import-missing-reiserfs = Memegang ReiserFS, yang tidak dapat dibaca oleh server ini.
import-missing-unrecognised = Isinya tidak dikenali{ $detail ->
    [none] .
   *[other]: { $detail }.
}
import-adopt-incomplete = Setiap disk, nama konfigurasi array diperlukan untuk mengadopsinya. Hubungkan disk yang hilang, atau impor hanya-baca untuk melihat file di disk lain.
import-encrypted = Disk terenkripsi
import-encrypted-hint = Terkunci. Anda akan dimintai frasa sandi Unraid.
import-unlocked-read-only = Tidak terkunci hanya-baca
import-unlocked-read-write = Tidak terkunci untuk diadopsi
import-lock = Kunci
import-locked = Disk terkunci lagi
import-unlock = Buka Kunci
import-unlock-title = Buka kunci { $name }
import-unlock-import = Masukkan frasa sandi yang Anda gunakan untuk memulai array di Unraid. Disk dibuka hanya untuk dibaca; tidak ada yang berubah pada mereka. Frasa sandi tidak disimpan. File kunci belum didukung.
import-unlock-adopt = Masukkan frasa sandi yang Anda gunakan untuk memulai array di Unraid. Disk dibuka baca-tulis untuk diadopsi. Frasa sandi tidak disimpan, jadi Anda harus memasukkannya lagi setiap kali memulai ulang. File kunci belum didukung.
unlock-passphrase = Frasa Sandi
unlock-passphrase-hint = Peka huruf besar-kecil, persis seperti yang Anda masukkan di Unraid
plan-missing-disks = { $count ->
    [one] { $disks } hilang atau tidak dapat digunakan, sehingga berkasnya tidak muncul.
   *[other] { $disks } hilang atau tidak dapat digunakan, sehingga berkasnya tidak muncul.
}

## Users

users-title = Pengguna
users-description = Akun Anda, dan semua orang yang dapat menggunakan server ini.
users-everyone = Setiap orang
users-add = Pengguna baru
user-name = Nama
user-role = Peran
user-password = Kata Sandi
user-password-hint = Setidaknya 12 karakter
user-password-title = Tetapkan kata sandi untuk { $name }
user-password-save = Tetapkan kata sandi
user-password-set = Kata sandi untuk { $name } disetel
user-remove = Hapus
user-remove-title = Hapus { $name }?
user-remove-body = Mereka tidak dapat lagi masuk atau membuka share. File mereka tetap ada.
user-added = { $name } ditambahkan
user-removed = { $name } dihapus
user-you = Anda
role-admin = Administrator
role-member = Anggota
snapshot-auto-hourly = Cuplikan setiap jam
snapshot-auto-daily = Cuplikan harian
snapshot-auto-weekly = Cuplikan mingguan
snapshot-auto-monthly = Cuplikan bulanan

## Account and share passwords

nav-account = Akun
account-title = Akun
account-description = Proses masuk Anda, proses masuk dua langkah, dan berbagi kata sandi.
account-shares-title = Bagikan
account-yours = Akun Anda
account-signed-in = Masuk sekarang
account-password-hint = Untuk masuk ke dasbor ini
account-password-title = Ubah kata sandi masuk Anda
account-password-current = Kata sandi saat ini
account-password-new = Kata sandi baru
account-password-sessions = Anda tetap masuk di sini. Setiap browser dan perangkat lain yang masuk saat Anda keluar.
account-password-changed = Kata sandi masuk diubah
account-totp = Masuk dua langkah
account-totp-hint = Proses masuk juga meminta kode dari aplikasi autentikator di ponsel Anda
account-totp-on-badge = Hidup
account-totp-off-badge = Mati
account-totp-short = Masuk dua langkah
account-totp-turn-on = Menyalakan
account-totp-turn-off = Mematikan
account-totp-on-title = Aktifkan masuk dua langkah
account-totp-scan = Pindai kode ini dengan aplikasi autentikator, lalu masukkan kode enam digit yang ditampilkan.
account-totp-qr = QR code untuk aplikasi pengautentikasi Anda
account-totp-manual = Atau ketik kunci ini ke dalam aplikasi:
account-totp-codes-title = Simpan kode pemulihan Anda
account-totp-codes-body = Setiap kode membuat Anda login satu kali jika ponsel Anda hilang. Simpan di tempat yang aman: hanya ditampilkan sekarang.
account-totp-codes-saved = Saya menyelamatkan mereka
account-totp-off-title = Nonaktifkan proses masuk dua langkah?
account-totp-off-body = Masukkan kode dari aplikasi pengautentikasi Anda. Masuk kemudian hanya meminta kata sandi Anda.
account-totp-off-done = Login dua langkah dinonaktifkan
share-password = Kata Sandi Berbagi
share-password-why = Berbagi menggunakan kata sandi terpisah, karena berbagi file menyimpannya dengan kurang aman dibandingkan kata sandi masuk Anda.
share-password-none = Tidak disetel · tidak dapat membuka share
share-password-none-short = Tidak ada kata sandi berbagi
share-password-set = Set · membuka share yang dapat mereka akses
share-password-set-self = Atur · untuk share yang dapat Anda buka
share-password-generate = Menghasilkan
share-password-choose = Memilih…
share-password-choose-title = Pilih kata sandi berbagi
share-password-save = Simpan
share-password-turn-off = Mematikan
share-password-generated-title = Kata sandi berbagi baru
share-password-generated-body = Gunakan kata sandi ini dengan nama { $name } ketika komputer Anda meminta untuk masuk ke berbagi. Itu hanya ditampilkan sekarang.
share-password-copy = Salin
share-password-copied = Disalin
share-password-copy-failed = Penyalinan tidak tersedia di sini; pilih kata sandi sebagai gantinya.
share-password-done = Selesai
share-password-saved = Bagikan kata sandi yang disimpan
share-password-removed = Akses berbagi dinonaktifkan
share-password-failed = Kata sandi berbagi tidak diubah

## Settings and time zone

nav-settings = Pengaturan
settings-title = Pengaturan
settings-description = Pengaturan untuk seluruh server.
settings-unavailable = Pengaturan tidak tersedia
settings-time-zone = Zona Waktu
settings-time-zone-hint = Cuplikan harian, mingguan, dan bulanan mengikuti hari-hari di zona ini, termasuk perubahan musim panas.
settings-time-zone-saved = Zona waktu disetel ke { $zone }
settings-time-zone-failed = Zona waktu tidak diubah
setup-time-zone = Zona Waktu
setup-time-zone-hint = Jadwal cuplikan mengikuti hari-hari zona ini. Anda dapat mengubahnya nanti di Pengaturan.

## Apps

nav-apps = Aplikasi
apps-title = Aplikasi
apps-description = Aplikasi ditinjau untuk Server enzimOS dan diinstal dengannya. Masing-masing berjalan sendiri-sendiri, hanya penyimpanan dan akses yang ditampilkan sebelum Anda menginstalnya.
apps-store = Toko
apps-installed = { $count ->
    [0]Dipasang
   *[other]Terpasang ({ $count })
}
apps-search = Cari aplikasi
apps-no-match = Tidak ada aplikasi yang cocok
apps-catalogue-problem = Katalog tidak dapat disegarkan; menunjukkan yang terakhir
apps-need-pool = Buat kolam terlebih dahulu
apps-need-pool-hint = Setiap aplikasi menyimpan datanya dalam kumpulan datanya sendiri di kumpulan, sehingga dapat diambil snapshotnya sebelum pembaruan.
apps-badge-installed = Dipasang
apps-badge-ai = Menggunakan AI
apps-badge-gpu-required = Membutuhkan GPU
apps-none-installed = Belum ada aplikasi
apps-none-installed-hint = Instal satu dari toko.
apps-update-available = { $version } tersedia
apps-status-running = Berjalan
apps-status-starting = Mulai
apps-status-unhealthy = Tidak merespons
apps-status-stopped = Dihentikan
apps-open = Buka
apps-version-licence = Versi { $version } · { $licence }
apps-it-may = Apa yang bisa dilakukannya
apps-homepage = Situs web proyek
apps-manual-migrations = Pembaruan pada aplikasi ini dapat mengubah basis datanya, sehingga tidak pernah diinstal secara otomatis. Datanya diambil terlebih dahulu.
apps-install = Pasang
apps-install-title = Instal { $name }
apps-install-review = Instal { $name }?
apps-installed-toast = { $name } diinstal
apps-pool = Kumpulan untuk datanya
apps-pool-hint = Kumpulan data aplikasi dibuat di sini dan diambil snapshotnya sebelum setiap pembaruan.
apps-share-rw = Aplikasi dapat membaca dan mengubah file di share ini.
apps-share-ro = Aplikasi hanya dapat membaca share ini.
apps-share-read-only = { $name } (hanya baca)
apps-share-missing = Buat share untuk “{ $label }” terlebih dahulu.
apps-restore-queued = Menginstal ulang setelah memulihkan pengaturan Anda
apps-restore-failed = { $reason }
apps-restore-why-download = Itu tidak dapat diunduh atau dimulai
apps-restore-why-pool = Datanya tidak ada di kumpulan yang dipulihkan
apps-restore-why-policy = Itu tidak lagi memenuhi aturan toko
apps-restore-why-gone = Itu tidak ada lagi di toko
apps-restore-why-port = Port webnya diambil
apps-restore-why-gpu = Dibutuhkan GPU yang tidak dimiliki server ini
apps-restore-why-other = Ada yang tidak beres
apps-restore-kept = Pemulihan belum menghapus data aplikasi Anda.
apps-restore-kept-pool = Hubungkan dan impor kumpulan yang menyimpan data aplikasi ini, lalu coba lagi.
apps-restore-section = Dari cadangan pengaturan Anda
apps-restore-retry-ask = Coba lagi…
apps-restore-failed-title = { $name } tidak dapat diinstal lagi
apps-restore-failed-because = { $reason }.
apps-restore-details = Detail
apps-restore-retry = Coba Lagi
apps-restore-retry-title = Instal { $name } lagi?
apps-restore-retry-done = { $name } diinstal kembali
apps-badge-restoring = Menginstal
apps-badge-restore-failed = Tidak dapat menginstal
apps-gpu = Gunakan GPU
apps-gpu-hint = Pemrosesan video dan foto lebih cepat.
apps-gpu-none = Server ini tidak memiliki GPU yang dapat digunakan aplikasi.
apps-coral = Gunakan TPU Karang
apps-coral-hint = Deteksi objek perangkat keras melalui Coral USB atau PCIe TPU yang terpasang.
apps-coral-none = Tidak ada Coral TPU yang terpasang ke server ini.
apps-macvlan-address = IP LAN khusus opsional (enzimos-lan macvlan)
apps-macvlan-hint = Biarkan kosong untuk mode jembatan terisolasi. Memasukkan alamat IPv4 yang dicadangkan akan mengekspos semua pendengar kontainer langsung di LAN Anda tanpa jaringan host.
apps-manage-meta = Kelola metadata { $dataset } versi { $version }
apps-update = Pembaruan
apps-update-to = Perbarui ke { $version }
apps-update-expands = Versi baru juga diperbolehkan untuk:
apps-update-snapshot = Datanya diambil terlebih dahulu; jika versi baru tidak dimulai, versi lama akan kembali dengan datanya.
apps-update-title = Perbarui { $name }?
apps-updated = { $name } diperbarui
apps-start = Mulai
apps-stop = Hentikan
apps-restart = Mulai Ulang
apps-start-title = Mulai { $name }?
apps-stop-title = Hentikan { $name }?
apps-restart-title = Mulai ulang { $name }?
apps-start-done = { $name } dimulai
apps-stop-done = { $name } dihentikan
apps-restart-done = { $name } dimulai ulang
apps-categories = Kategori
apps-category-all = Semua
apps-category-ai = AI
apps-category-backup = Cadangan
apps-category-development = Perkembangan
apps-category-documents = Dokumen
apps-category-files = Berkas
apps-category-home = Rumah pintar
apps-category-media = Media
apps-category-monitoring = Pemantauan
apps-category-music = Musik
apps-category-network = Jaringan
apps-category-passwords = Kata Sandi
apps-category-photos = Foto
apps-category-productivity = Produktivitas
apps-category-security = Keamanan
apps-screenshots = Tangkapan layar
apps-screenshot-n = { $name } tangkapan layar { $n }
apps-screenshot-previous = Sebelumnya
apps-screenshot-next = Berikutnya
apps-settings = Pengaturan
apps-settings-title = pengaturan { $name }
apps-settings-hint = Choose the shares it uses. Datanya sendiri tetap di { $dataset }.
apps-settings-none = Aplikasi ini tidak memiliki pengaturan untuk diubah.
apps-settings-confirm = Simpan dan mulai ulang
apps-settings-done = { $name } dimulai ulang dengan pengaturan barunya
step-app-configure = Menyimpan pengaturannya…
plan-step-app-configure = Simpan pengaturan baru
plan-app-changes = Perubahan
plan-app-share-change = { $label }: { $from } → { $to }
plan-app-gpu-on = Gunakan GPU
plan-app-gpu-off = Berhenti menggunakan GPU
apps-logs = Log
apps-version = Versi { $version }
apps-licence = Lisensi: { $licence }
apps-manage = Mengelola
capability-net-bind-service = Gunakan port jaringan standar
capability-net-admin = Ubah pengaturan jaringan
capability-net-raw = Kirim lalu lintas jaringan mentah
capability-net-broadcast = Kirim siaran di jaringan
capability-sys-admin = Kelola sistemnya
capability-chown = Ubah siapa pemilik filenya
capability-dac-override = Buka file apa pun yang dapat dijangkau
capability-fowner = Ubah izin file apa pun
capability-setuid = Beralih ke pengguna lain
capability-setgid = Beralih ke grup lain
capability-sys-nice = Jalankan dengan prioritas lebih tinggi
capability-kill = Hentikan proses lainnya
apps-logs-title = { $name } log
apps-logs-empty = Belum ada yang dicatat.
apps-remove = Hapus
apps-remove-title = Hapus { $name }?
apps-removed = { $name } dihapus
apps-keep-data = Simpan datanya
apps-keep-data-hint = { $dataset } tetap, jadi instal ulang dapat menggunakannya.
permission-storage-share-ro = Baca share yang Anda pilih untuk “{ $label }”
permission-storage-share-rw = Baca dan ubah share yang Anda pilih untuk “{ $label }”
permission-storage-data-rw = Simpan “{ $label }” dalam kumpulan datanya sendiri
permission-storage-data-ro = Baca “{ $label }”
permission-gpu-optional = Gunakan GPU, jika Anda mengizinkannya
permission-gpu-required = Gunakan GPU
permission-coral-optional = Gunakan Coral USB/PCIe TPU yang terpasang, jika Anda mengizinkannya
permission-coral-required = Gunakan Coral USB/PCIe TPU yang terpasang
permission-host-network = Gunakan jaringan server secara langsung, untuk menemukan perangkat
permission-macvlan = Alamat LAN khusus opsional pada enzimos-lan (macvlan) untuk penemuan perangkat lokal tanpa jaringan host
permission-lan-ports = Ditemukan oleh perangkat di jaringan rumah Anda (port { $ports })
permission-capabilities = Gunakan hak istimewa sistem ini: { $capabilities }
permission-ai = Gunakan AI server
plan-app-version = Versi
plan-app-web = Alamat web
plan-app-share-ro = Baca share { $share } sebagai “{ $label }”
plan-app-share-rw = Baca dan ubah share { $share } menjadi “{ $label }”
plan-app-data = Simpan “{ $label }” dalam kumpulan datanya sendiri, { $dataset }
plan-app-images = { $count ->
    [one]Gambar
   *[other]Gambar ({ $count })
}
plan-app-host-network = Ia menggunakan jaringan server secara langsung. Alasan yang ditinjau: { $reason }
plan-app-expansions = Versi baru juga diperbolehkan untuk:
plan-app-migrations = Pembaruan ini dapat mengubah database aplikasi. Datanya diambil terlebih dahulu.
plan-app-delete-data = Datanya di { $dataset } dihapus, beserta snapshot-nya.
plan-app-keep-data = Datanya di { $dataset } disimpan.
plan-step-app-dataset = Buat kumpulan datanya
plan-step-app-pull = Unduh itu
plan-step-app-start = Mulailah
plan-step-app-health = Periksa apakah itu dimulai
plan-step-app-snapshot = Ambil cuplikan datanya
plan-step-app-rollback-on-failure = Jika tidak menjawab, kembali ke versi saat ini dan datanya
plan-step-app-stop = Hentikan
plan-step-app-keep-data = Simpan datanya
plan-step-app-delete-data = Hapus datanya
step-checking = Memeriksa…
step-app-dataset = Membuat kumpulan datanya…
step-app-pull = Mengunduh…
step-app-start = Mulai…
step-app-health = Menunggu jawabannya…
step-app-snapshot = Memotret datanya…
step-app-rollback = Ia tidak menjawab; kembali…
step-app-stop = Henti…
step-app-delete-data = Menghapus datanya…
share-password-none-self = Tidak disetel · Anda tidak dapat membuka share
share-password-change = Mengubah…
share-password-change-title = Ubah kata sandi berbagi
share-password-change-body = Komputer yang menyimpan kata sandi berbagi saat ini akan memerlukan kata sandi baru.
share-password-off-title = Matikan akses berbagi untuk { $name }?
share-password-off-body = Komputer yang menggunakan kata sandi share saat ini tidak dapat lagi membuka share.
user-sign-in-password = Kata sandi masuk
user-sign-in-password-hint = Untuk dasbor. Mengakhiri setiap sesi akun ini.
user-change = Mengubah…
apps-badge-update = Pembaruan Tersedia
apps-update-allow = Izinkan dan perbarui
apps-create-pool = Buat kolam
plan-app-allowed = Itu akan diizinkan
expansion-storage = Gunakan penyimpanan baru “{ $key }”
expansion-storage-access = Ubah fungsinya dengan “{ $key }”

## Devices and pairing
nav-devices = Perangkat
devices-title = Perangkat
devices-description = Komputer dipasangkan dengan { $server }. Pasangkan komputer dari halaman Pengaturan › Server.
devices-unavailable = Perangkat tidak tersedia
devices-list-title = Perangkat berpasangan
devices-none = Tidak ada komputer yang dipasangkan
devices-none-hint = Pada komputer enzimOS, buka Pengaturan › Server dan pilih { $server }.
devices-backups-title = Cadangan
devices-backups-kept = Cadangan disimpan di { $dataset }
devices-backups-kept-hint = Cadangan setiap komputer dienkripsi di komputer. Server menyimpan snapshot hariannya selama dua minggu.
devices-backups-none = Komputer yang dipasangkan belum dapat membuat cadangan
devices-backups-none-hint = Pilih kumpulan untuk menyimpan cadangan terenkripsinya.
devices-backups-no-pool = Buat kolam terlebih dahulu; cadangan disimpan dalam satu.
devices-backups-set-up = Pilih kolam…
devices-backups-set-up-title = Simpan cadangan di kumpulan
devices-backups-set-up-body = Komputer yang dipasangkan mencadangkan ke himpunan data baru di kumpulan ini. Cadangannya dienkripsi di setiap komputer, sehingga server tidak dapat membacanya.
devices-backups-pool = Pool
devices-backups-set-up-confirm = Siapkan cadangan
devices-backups-ready = Komputer yang dipasangkan sekarang dapat membuat cadangan
device-feature-backups = Cadangan
device-feature-ai = AI
device-feature-files = Berkas
device-feature-notifications = Notifikasi
device-seen = terlihat { $when }
device-paired = dipasangkan { $when }
device-backups = Cadangan menggunakan { $used }
device-backups-of = Cadangan menggunakan { $used } dari { $quota }
device-ai-today = { $count ->
    [one]1 permintaan AI hari ini
   *[other]{ $count } AI permintaan hari ini
}
device-cleanup = Izinkan pembersihan
device-cleanup-until = Dapat menghapus cadangan lama hingga { $time }
device-cleanup-stop = Hentikan pembersihan
device-cleanup-allowed = { $name } dapat menghapus cadangan lama selama satu jam
device-cleanup-failed = Pembersihan tidak diperbolehkan
device-quota = Ruang cadangan…
device-quota-title = Ruang cadangan untuk { $name }
device-quota-label = Ruang paling luas, di GB
device-quota-hint = Biarkan kosong tanpa batas selain ruang kosong kolam.
device-quota-invalid = Masukkan jumlah gigabyte
device-quota-save = Simpan
device-quota-failed = Ruang cadangan tidak diubah
device-remove = Menghapus…
device-remove-title = Hapus { $name }?
device-remove-body = Tidak bisa lagi mencapai { $server }. Untuk menggunakan server lagi, pasangkan kembali.
device-remove-backups = Cadangannya tetap berada di server, dan komputer lain { $account } dapat memulihkannya.
device-remove-files = Kata sandi bersama { $account } berubah, dan komputer pasangan { $account } lainnya menerima yang baru.
device-remove-confirm = Hapus
device-removed = { $name } telah dihapus
device-remove-failed = Komputer tidak dihapus
pairing-code-title = Memasangkan { $device }
pairing-code-body = { $account } sedang memasangkan { $device }. Ketik kode ini di { $device }.
pairing-code-label = Kode berpasangan
pairing-code-expires = Kedaluwarsa dalam { $time }
pairing-code-hint = Jika Anda tidak memulainya, jangan bagikan kodenya, dan batalkan pemasangan. Kode ini hanya berfungsi untuk satu kali percobaan.
pairing-code-hint-console = Jika Anda tidak memulai ini, jangan bagikan kodenya. Kode ini hanya berfungsi untuk satu kali percobaan.
pairing-code-cancel = Batalkan pemasangan
pairing-cancel-failed = Pasangan itu tidak dibatalkan

## Settings: apps and AI
settings-apps-title = Aplikasi
settings-plain-ports = Alamat web biasa di jaringan rumah
settings-plain-ports-hint = Aplikasi juga menjawab di http://{ $server }.local dan port mereka sendiri. Matikan ini untuk hanya menggunakan alamat aman mereka.
settings-plain-ports-open-title = Buka alamat web biasa aplikasi?
settings-plain-ports-close-title = Tutup alamat web biasa aplikasi?
settings-plain-ports-open = Buka dan mulai ulang aplikasi
settings-plain-ports-close = Tutup dan mulai ulang aplikasi
settings-plain-ports-opened = Alamat web biasa aplikasi terbuka
settings-plain-ports-closed = Aplikasi hanya menjawab di alamat amannya
settings-ai-title = AI
settings-ai-ready = Komputer dan aplikasi yang dipasangkan dapat menggunakan AI server
settings-ai-running = Berjalan
settings-ai-stopped = Tidak berjalan
settings-ai-models = Model: { $models }
settings-ai-no-models = AI server tidak memiliki model
settings-ai-no-models-hint = Tambahkan model di server untuk menggunakannya dari komputer dan aplikasi yang dipasangkan.
settings-ai-off = AI server tidak berjalan
settings-ai-off-hint = Komputer yang dipasangkan tetap menggunakan AI miliknya sendiri. Instal layanan AI di server untuk berbagi model yang lebih besar.
boot-title = Keamanan boot dan disk
boot-description = Bagaimana server ini memulai dan melindungi disk sistemnya.
boot-on = Hidup
boot-off = Mati
boot-unavailable = Tidak Tersedia
boot-secure = Boot Aman
boot-secure-on = Firmware hanya memulai perangkat lunak boot yang ditandatangani, dan sistem harus membawa kunci server ini sendiri.
boot-secure-off = Dinonaktifkan pada firmware, sehingga server juga akan memulai perangkat lunak yang tidak ditandatangani.
boot-secure-unavailable = Firmware server ini tidak memiliki Secure Boot, atau dimulai dalam mode lawas (BIOS).
boot-lockdown = Penguncian kernel
boot-lockdown-on = Memblokir modul kernel yang tidak ditandatangani dan cara lain untuk mengubah kernel yang sedang berjalan, bahkan untuk administrator.
boot-lockdown-off = Mati: server ini diinstal sebelum penguncian merupakan bagian dari enzimOS Server, atau memulai sistem yang berbeda.
boot-disk = Enkripsi disk sistem
boot-encrypted = Terenkripsi
boot-not-encrypted = Tidak dienkripsi
boot-disk-encrypted = Sistem dan kunci server ini dienkripsi. Kumpulan penyimpanan di disk lain tidak dienkripsi dengan ini.
boot-disk-plain = Instal ulang server untuk mengenkripsi disk sistemnya. Kumpulan penyimpanan di disk lain disimpan.
boot-unlock = Membuka kunci di awal
boot-unlock-automatic = Otomatis
boot-unlock-setting-up = Menyiapkan
boot-unlock-recovery = Kunci Pemulihan
boot-unlock-sealed = TPM membuka kunci disk ketika server memulai sistem yang ditandatanganinya sendiri, termasuk setelah pembaruan. Jika pengaturan booting berubah, server akan meminta kunci pemulihannya.
boot-unlock-first-start = Membuka kunci secara otomatis. Penyiapan selesai pada permulaan berikutnya.
boot-unlock-custom = TPM membuka kunci disk dengan pengaturan yang dilakukan di luar dasbor.
boot-unlock-none = Ketik kunci pemulihan di layar server pada setiap permulaan, atau atur buka kunci otomatis di bawah.
boot-unlock-no-tpm = Server ini tidak memiliki TPM: ketikkan kunci pemulihan di layar server setiap kali dimulai.
boot-rebind = Atur lagi buka kunci otomatis
boot-rebind-hint = Setelah server meminta kunci pemulihannya saat memulai, misalnya setelah menyalakan Secure Boot atau pembaruan firmware.
boot-rebind-button = Mendirikan…
boot-rebind-title = Buka kunci otomatis lagi?
boot-rebind-body = TPM akan membuka kunci disk setiap kali server memulai seperti saat ini. Masukkan kunci pemulihan yang Anda tulis saat menginstal. Itu tidak disimpan.
boot-recovery-key = Kunci Pemulihan
boot-rebind-confirm = Mendirikan
boot-rebind-done = Disk akan terbuka kembali secara otomatis
boot-enable-title = Aktifkan Secure Boot
boot-enable-note = Mengaktifkan Secure Boot mengubah cara server memulai, jadi pada saat itu server meminta kunci pemulihannya. Siapkan kuncinya, lalu atur lagi buka kunci otomatis di sini.
boot-enable-firmware = Hubungkan layar dan keyboard, mulai ulang server dan aktifkan Secure Boot dalam pengaturan firmware-nya. Jika tidak dapat dimulai, izinkan juga sertifikat pihak ketiga (Microsoft UEFI CA) di sana.
boot-enable-mok = Pada permulaan berikutnya, tekan tombol ketika manajer MOK berwarna biru muncul. Pilih "Daftarkan kunci dari disk", pilih partisi boot, lalu ENROLL_THIS_KEY.cer.
boot-enable-fingerprint = Periksa apakah sidik jarinya adalah:
boot-enable-reboot = Konfirmasikan, lalu pilih Reboot.

## System updates
updates-title = Pembaruan
updates-unavailable = Pembaruan tidak tersedia
updates-description = Rilis mana yang dijalankan server ini, dan kapan diperbarui.
updates-release = Lepaskan { $sequence } · { $released }
updates-release-unknown = Rilis tidak diketahui
updates-checking = Memeriksa pembaruan…
updates-never-checked = Belum diperiksa.
updates-check-error = Pemeriksaan terakhir gagal: { $error }
updates-available = Rilis { $sequence } tersedia.
updates-up-to-date = Terkini. Diperiksa { $when }.
updates-check = Periksa sekarang
updates-checking-short = Memeriksa…
updates-check-failed = Tidak dapat memeriksa pembaruan
updates-install = Memperbarui…
updates-install-title = Instal rilis { $sequence }
updates-install-confirm = Perbarui dan mulai ulang
updates-installed = Pembaruan telah diinstal. Server dimulai ulang.
updates-restore-point = Titik Pemulihan
updates-restore-point-hint = Sistem seperti rilis { $sequence }, menyimpan { $when }. Data Anda bukan bagian darinya.
updates-restore-point-hint-unknown = Sistem seperti sebelum pembaruan terakhir, menyimpan { $when }. Data Anda bukan bagian darinya.
updates-no-restore-point = Belum ada titik pemulihan
updates-no-restore-point-hint = Setiap pembaruan akan menyimpan sistem seperti semula, sehingga Anda dapat kembali lagi. Hanya yang terakhir yang disimpan.
updates-roll-back = Putar kembali…
updates-roll-back-title = Kembali ke titik pemulihan
updates-roll-back-confirm = Putar kembali dan mulai ulang
updates-rolling-back = Server dimulai ulang dan kembali ke titik pemulihan.
updates-automatic = Pembaruan otomatis
updates-automatic-hint-on = Menginstal rilis baru pada waktu ini setiap hari, lalu memulai ulang. Aplikasi berhenti selama beberapa menit.
updates-automatic-hint-off = Mati. Pembaruan hanya diinstal jika Anda memilihnya.
updates-automatic-time = Waktu hari ini
updates-schedule-failed = Tidak dapat mengubah pembaruan otomatis
updates-custom = Kustom
updates-custom-source = Pembaruan datang dari sumber lain
updates-custom-source-hint = { $url }, ditandatangani dengan kunci { $key }.
updates-default-source = Gunakan sumber default
updates-default-source-title = Ambil pembaruan dari enzim.dev lagi
updates-default-source-done = Pembaruan datang lagi dari enzim.dev.
updates-unsupported = Server ini tidak dapat memperbarui dirinya sendiri
updates-unsupported-hint = Itu diinstal sebelum pembaruan ada. Untuk mendapatkan pembaruan, instal ulang. Kumpulan di disk lain disimpan dan dapat diimpor lagi. Pengaturan, akun, dan komputer yang dipasangkan diatur kembali.
updates-reinstall-needed = Instal ulang diperlukan
plan-update-released = Dilepaskan
plan-update-restore-point = Sistem seperti sekarang disimpan sebagai titik pemulihan. Jika sistem yang diperbarui tidak dimulai, server akan kembali ke sistem itu sendiri.
plan-update-restore-point-replaced = Sistem seperti sekarang menggantikan titik pemulihan saat ini. Jika sistem yang diperbarui tidak dimulai, server akan kembali ke sistem itu sendiri.
plan-update-restart = Server dimulai ulang ketika pembaruan diinstal.
plan-update-restart-apps = Server dimulai ulang ketika pembaruan diinstal. { $apps } berhenti dan mulai lagi setelahnya.
plan-update-packages = { $count ->
    [one]1 paket berubah
   *[other]{ $count } paket berubah
}
plan-update-new = baru, { $version }
plan-rollback-target = Kembali ke
plan-rollback-to-unknown = Sistem seperti sebelum pembaruan terakhir
plan-rollback-keeps = Kumpulan, pembagian, snapshot, dan data aplikasi tidak diubah.
plan-rollback-undoes = Perubahan pada pengaturan, akun, dan komputer berpasangan yang dilakukan sejak pembaruan akan dibatalkan.
plan-rollback-restart = Server dimulai ulang hingga selesai.
plan-rollback-restart-apps = Server dimulai ulang hingga selesai. { $apps } berhenti dan mulai lagi setelahnya.
step-update-verify = Memeriksa apakah pembaruan itu asli…
step-update-download = Mengunduh pembaruan…
step-apps-stop = Menghentikan aplikasi…
step-restore-point = Menyimpan titik pemulihan…
step-update-install = Menginstal pembaruan…
step-boot-update = Mempersiapkan sistem baru untuk memulai…
step-restart = Memulai ulang…

## Linked servers
nav-servers = Server
nav-network = Jaringan
servers-title = Server
servers-description = Server ini dan Server enzimOS terhubung dengannya. Menghubungkan memerlukan administrator kedua server.
servers-link = Tautkan server
servers-unavailable = Server tidak tersedia
servers-this = pelayan ini
servers-linked-by = { $host } · ditautkan oleh { $account } { $when }
servers-none = Tidak ada server lain yang terhubung
servers-none-hint = Tautkan Server enzimOS lain untuk melihat keduanya di sini dan di halaman Server server tersebut.
servers-open = Buka
servers-unlink = Batalkan tautan…
servers-unlink-title = Putuskan tautan { $name }?
servers-unlink-body = { $name } dan { $server } berhenti muncul satu sama lain. Tidak ada yang dihapus di salah satu server, dan Anda dapat menautkannya kembali.
servers-unlink-confirm = Putuskan tautan
servers-unlinked = { $name } tidak tertaut
servers-unlink-failed = Tidak dapat membatalkan tautan server
servers-linked = { $name } tertaut
servers-state-good = Baik
servers-state-attention = Perlu perhatian
servers-state-unreachable = Tidak menjawab
servers-state-unlinked = Tidak tertaut di sana
servers-unreachable-hint = Itu tidak menjawab. Mungkin mati atau di jaringan lain.
servers-unreachable-since = Terakhir dijawab { $when }. Mungkin mati atau di jaringan lain.
servers-unlinked-hint = Ia tidak lagi menerima server ini. Putuskan tautannya di sini, lalu tautkan lagi jika Anda mau.
servers-apps = Aplikasi
servers-apps-running = { $running } dari { $installed } berjalan
servers-computers = Komputer
servers-computers-count = { $count ->
    [one]1 berpasangan
   *[other]{ $count } berpasangan
}
servers-processor = Prosesor
servers-memory = Ingatan
servers-of = { $used } dari { $total }
servers-pool-used = Ruang yang digunakan di { $name }
servers-no-pools = Belum ada kolam.
servers-version-uptime = Versi { $version } · berjalan untuk { $uptime }
servers-link-title = Tautkan server
servers-link-body = Masuk dengan akun administrator server lain. Server itu kemudian menampilkan kode enam digit di dasbor dan layarnya, yang Anda ketik di sini.
servers-link-looking = Mencari server di jaringan ini…
servers-link-nearby = Server di jaringan ini
servers-link-address = pelayan
servers-link-address-hint = Namanya, seperti nas.local, atau alamatnya.
servers-link-account = Administrator di server itu
servers-link-account-hint = Akun di server lain, bukan di server ini.
servers-link-totp = Akun itu membutuhkan faktor kedua.
servers-link-totp-label = Kode dari aplikasi pengautentikasi
servers-link-continue = Lanjutkan
servers-link-code-title = Masukkan kode dari { $server }
servers-link-code-body = { $server } sekarang menampilkan kode enam digit di dasbor dan layarnya sendiri. Ketik di sini.
servers-link-code = Kode
servers-link-confirm = Link
servers-link-unreachable = Server lain tidak menjawab. Periksa namanya, dan apakah itu ada di jaringan ini.
pairing-link-title = { $device } ingin menautkan
pairing-link-body = { $account } sedang menghubungkan server { $device } ke server ini. Ketik kode ini di { $device }.
pairing-link-hint = Jika Anda tidak memulainya, jangan bagikan kodenya, dan batalkan tautannya. Kode ini hanya berfungsi untuk satu kali percobaan.
pairing-link-hint-console = Jika Anda tidak memulai ini, jangan bagikan kodenya. Kode ini hanya berfungsi untuk satu kali percobaan.
pairing-link-cancel = Jangan tautkan

## Changing a pool's layout

vdev-mirror = Cermin dari disk { $count }
vdev-raidz1 = RAIDZ1 dari disk { $count }
vdev-raidz2 = RAIDZ2 dari disk { $count }
vdev-raidz3 = RAIDZ3 dari disk { $count }
vdev-disk = Satu disk
vdev-role-data = Data · { $kind }
vdev-role-special = Khusus (metadata dan file kecil) · { $kind }
vdev-role-cache = Baca cache · { $kind }
vdev-role-log = Tulis catatan · { $kind }
vdev-role-spare = Cadangan · { $kind }
vdev-role-dedup = Tabel Dedup · { $kind }
pool-activity = Bekerja di latar belakang
pool-cache-remove = Hapus
pool-change = Ganti kolam…
pool-change-title = Ubah { $name }
pool-change-advanced = Lanjutan
pool-datasets = Kumpulan data
pool-change-special-disks = Pilih 2 atau 3 SSD
pool-change-cache-disks = Pilih SSD
pool-change-no-ssds = Tidak ada SSD kosong. Cache baca dan SSD cepat untuk metadata hanya membantu pada SSD, jadi hard disk tidak ditawarkan.
pool-change-disks = { $count ->
    [one]Pilih disk
   *[other]Pilih disk { $count } atau lebih
}
pool-change-no-disks = Tidak ada disk kosong. Tambahkan disk ke server, atau hapus disk dengan data lama di bawah Disk.
pool-change-cache = Tambahkan cache baca SSD
pool-change-cache-why = Menyimpan salinan file yang sering dibaca pada disk cepat. Aman: jika disk gagal, tidak ada yang hilang, jadi satu disk saja sudah cukup.
pool-change-cache-title = Tambahkan cache baca ke { $name }
pool-change-cache-hint = Pilih disk cepat, seperti NVMe SSD. Ini mempercepat membaca file yang sering Anda buka; menulis tidak lebih cepat.
pool-change-cache-confirm = Hapus dan tambahkan sebagai cache
pool-change-cache-done = Baca cache ditambahkan ke { $name }
pool-change-space = Tambahkan disk untuk lebih banyak ruang
pool-change-space-why = Menambahkan sekelompok disk dengan perlindungan yang sama seperti kumpulan lainnya.
pool-change-space-title = Tambahkan disk ke { $name }
pool-change-space-hint = { $count ->
    [one]Tambahkan satu disk. Kumpulan tersebut menyebarkan file baru ke semua disknya.
   *[other]Tambahkan disk { $count } atau lebih, simpan dengan cara yang sama seperti disk kumpulan lainnya. Disk dengan ukuran yang sama tidak membuang-buang ruang.
}
pool-change-space-single-warning = Kumpulan ini tidak memiliki salinan. Menambahkan disk akan menambah ruang, tetapi kehilangan salah satu disk akan kehilangan keseluruhan kumpulan. Tambahkan disk cermin untuk menyimpan salinan.
pool-change-space-confirm = Hapus dan tambahkan
pool-change-space-done = Disk ditambahkan ke { $name }
pool-change-attach-raidz = Tambahkan satu disk ke RAIDZ
pool-change-attach-raidz-why = Ekspansi RAIDZ: kumpulan bertambah sekitar satu ruang disk saat tetap online. File yang ditulis sebelumnya mempertahankan tata letak paritas lama hingga ditulis ulang.
pool-change-attach-mirror = Tambahkan disk cermin
pool-change-attach-mirror-why = Menyimpan salinan lengkap semuanya di disk lain, sehingga kumpulan dapat bertahan jika kehilangan satu disk.
pool-change-attach-title = Tambahkan disk ke { $name }
pool-change-attach-hint = Pilih disk yang setidaknya sebesar disk kumpulan. Penyalinan berjalan di latar belakang; kolam tetap dapat digunakan.
pool-change-attach-confirm = Hapus dan tambahkan
pool-change-attach-done = { $name } sedang memasukkan disk baru
pool-change-upgrade = Ganti disk dengan yang lebih besar
pool-change-upgrade-why = Tukar disk satu per satu sementara kumpulan mempertahankan perlindungannya. Setelah setiap disk dalam grup menjadi lebih besar, kumpulan akan bertambah dengan sendirinya.
pool-change-upgrade-title = Ganti disk { $name } dengan yang lebih besar
pool-change-upgrade-hint = Disk lama tetap digunakan hingga disk baru memiliki salinan lengkap, lalu meninggalkan kumpulan data lama hingga Anda menghapusnya. Ganti yang lain dengan cara yang sama.
pool-change-upgrade-old = Disk untuk dikeluarkan
pool-change-upgrade-new = Disk yang lebih besar untuk dimasukkan
pool-change-upgrade-confirm = Hapus disk baru dan ganti
pool-change-upgrade-done = { $name } sekarang menggunakan disk yang lebih besar
pool-change-special = Tambahkan SSD cepat untuk daftar folder dan file kecil
pool-change-special-why = Menempatkan metadata dan file kumpulan hingga 64 KB pada SSD cepat. Hanya dicerminkan: jika hilang, seluruh kumpulan hilang.
pool-change-special-title = Tambahkan SSD cepat ke { $name }
pool-change-special-hint = Pilih dua atau tiga SSD; mereka menjadi cermin. Daftar folder dan file kecil menjadi lebih cepat.
pool-change-special-warning = Vdev khusus menjadi bagian dari kumpulan untuk selamanya. Jika semua disknya gagal, setiap file di { $name } akan hilang, bahkan di disk lainnya. Gunakan SSD yang bagus, jangan pernah menggunakan disk USB.
pool-change-special-confirm = Hapus dan tambahkan SSD
pool-change-special-done = SSD cepat ditambahkan ke { $name }
pool-change-remove-cache-title = Hapus cache baca dari { $name }?
pool-change-remove-cache-hint = Tidak ada yang hilang: cache hanya menyimpan salinan. Disk menyimpan data lamanya sampai Anda menghapusnya.
pool-change-remove-cache-confirm = Hapus
pool-change-remove-cache-done = Baca cache dihapus dari { $name }
pool-change-delete = Hapus kumpulan ini
pool-change-delete-why = Menghapus kumpulan dan bagiannya serta membebaskan disknya. Disk mungkin masih menyimpan data yang dapat dibaca sampai Anda menghapusnya.
pool-change-delete-title = Hapus { $name }?
pool-change-delete-hint = Tinjauan mencantumkan apa yang bergantung pada { $name }. Bagiannya dan aplikasi yang menggunakannya dihapus terlebih dahulu.
pool-change-delete-warning = Setiap file, snapshot, dan cadangan di { $name } dihapus selamanya. Salin apa pun yang Anda perlukan terlebih dahulu.
pool-change-delete-type = Ketik { $name } untuk mengonfirmasi
pool-change-delete-confirm = Hapus kumpulan
pool-change-delete-done = { $name } dihapus; disknya mungkin masih menyimpan data yang dapat dibaca sampai Anda menghapusnya
step-pool-add = Menambahkan disk…
step-pool-expand = Memulai ekspansi…
step-pool-mirror = Memasang disk…
step-pool-remove-device = Melepaskan diska…
step-pool-stop-apps = Menghentikan dan menghapus aplikasinya…
step-pool-remove-shares = Menghapus sahamnya…
step-pool-destroy = Menghapus kolam…
step-disk-erase = Menghapus disk…
plan-step-checking-disks = Periksa apakah disk tersebut sesuai dengan pilihan Anda
plan-step-pool-add = Tambahkan disk ke kumpulan
plan-step-pool-expand = Perluas RAIDZ sebanyak satu disk; itu selesai di latar belakang
plan-step-pool-mirror = Pasang disknya; salinan selesai di latar belakang
plan-step-pool-remove-device = Keluarkan disk cache dari kumpulan
plan-step-pool-stop-apps = Hentikan dan hapus aplikasi yang menggunakannya
plan-step-pool-remove-shares = Hapus bagiannya
plan-step-pool-destroy = Hapus kolam
plan-step-disk-erase = Hapus seluruh disk
plan-added = Menambahkan
plan-cache-safe = Cache hanya menyimpan salinan: kehilangannya tidak berarti kehilangan data.
plan-special-risk = Kehilangan vdev khusus ini akan kehilangan seluruh kumpulan. Ini adalah cermin, jadi salah satu disknya bisa gagal dengan aman.
plan-no-redundancy = Kumpulan tidak menyimpan salinan: kehilangan salah satu disknya berarti kehilangan segalanya.
plan-expands = File yang ditulis sebelum perluasan mempertahankan tata letak paritas lama hingga ditulis ulang.
plan-destroys = Segala sesuatu di kumpulan itu dihapus.
plan-removes-shares = Saham yang dihapus: { $shares }
plan-removes-apps = Aplikasi dihapus (datanya di kumpulan ini dihapus): { $apps }
plan-removes-backups = Cadangan perangkat yang disimpan di sini dihapus: { $dataset }
plan-removes-datasets = Kumpulan data dihapus: { $datasets }
plan-removes-snapshots = { $count ->
    [one]Satu cuplikan dihapus
   *[other]{ $count } snapshot dihapus
}
plan-upgrade = Disk lama tetap berada di kumpulan sampai disk baru menyimpan salinan lengkap.
plan-removed-disks = Meninggalkan kolam

## Files

files-title = Berkas
files-description = File-file yang dibagikan dapat Anda buka, saat komputer Anda melihatnya melalui jaringan.
files-share = Berbagi
files-location = Lokasi
files-upload = Unggah
files-new-folder = Folder Baru
files-no-shares = Belum ada bagian yang dibuka
files-no-shares-hint = Administrator memberi Anda akses pada halaman Berbagi.
files-read-only = Anda dapat melihat dan mengunduh dari { $share }, tetapi tidak dapat mengubahnya.
files-empty = Folder ini kosong.
files-empty-writable = Folder ini kosong. Letakkan file di sini atau gunakan Unggah.
files-drop-hint = Letakkan file di sini untuk mengunggahnya ke folder ini.
files-name = Nama
files-size = Ukuran
files-modified = Dimodifikasi
files-select-all = Pilih semuanya
files-select = Pilih { $name }
files-selected = { $count ->
    [one]1 dipilih
   *[other]{ $count } dipilih
}
files-download = Unduh
files-rename = Ganti Nama
files-move = Bergerak
files-delete = Hapus
files-restore = Pulihkan
files-snapshots = Versi sebelumnya
files-other-snapshot = Lain waktu
files-snapshots-title = Versi sebelumnya dari { $share }
files-snapshots-hint = Snapshot menjaga pembagian tetap seperti semula. Buka satu untuk melihat-lihat dan memulihkan file darinya.
files-snapshots-none = Belum ada cuplikan. Aktifkan untuk kumpulan data berbagi ini di halaman Jepretan.
files-in-snapshot = Anda melihat bagian ini seperti pada { $when }. Ini hanya bisa dibaca; pilih file dan pulihkan.
files-back-to-now = Kembali ke sekarang
files-snapshot-manual = Diambil dengan tangan: { $name }
files-uploads = Mengunggah
files-move-to = Pindah ke
files-move-no-folders = Tidak ada folder di sini.
files-mkdir-title = Folder Baru
files-mkdir-confirm = Buat
files-mkdir-done = Folder Dibuat
files-rename-title = Ganti nama “{ $name }”
files-rename-confirm = Ganti Nama
files-rename-done = Berganti nama
files-move-title = { $count ->
    [one]Pindahkan “{ $name }”
   *[other]Pindahkan { $count } item
}
files-move-confirm = Pindah ke sini
files-move-done = { $count ->
    [one]Terharu
   *[other]{ $count } item dipindahkan
}
files-delete-title = { $count ->
    [one]Hapus “{ $name }”?
   *[other]Hapus { $count } item?
}
files-delete-body = File yang terhapus akan hilang selamanya.
files-delete-body-snapshots = Anda bisa mendapatkannya kembali dari versi sebelumnya sementara snapshot-nya disimpan.
files-delete-confirm = Hapus
files-delete-done = { $count ->
    [one]Dihapus
   *[other]{ $count } item dihapus
}
files-restore-title = { $count ->
    [one]Pulihkan “{ $name }”?
   *[other]Pulihkan item { $count }?
}
files-restore-body = Mereka disalin kembali seperti pada { $when }. File dengan nama yang sama sekarang disimpan; salinan yang dipulihkan mendapatkan nomor.
files-restore-confirm = Pulihkan
files-restored = { $count ->
    [one]Pulih
   *[other]{ $count } item dipulihkan
}

## Maintenance

settings-maintenance = Pemeliharaan
settings-logs = Log
settings-logs-hint = Apa yang ditulis server, terbaru terakhir. Berguna ketika sesuatu tidak berfungsi.
settings-logs-source = Log yang mana
settings-logs-show = Tampilkan
settings-logs-refresh = Segarkan
settings-logs-empty = Tidak ada yang dicatat.
settings-logs-problems = Peringatan dan kesalahan
settings-logs-server = enzimOS Server
settings-logs-storage = Kumpulan dan disk
settings-logs-shares = Bagikan
settings-logs-network = Jaringan dan VPN
settings-logs-apps = Aplikasi
settings-logs-vms = Mesin virtual
settings-logs-updates = Pembaruan
settings-restart = Mulai Ulang
settings-restart-hint = Aplikasi dan berbagi berhenti dengan sempurna dan mulai lagi dengan sendirinya.
settings-restart-button = Mulai Ulang
settings-restart-title = Mulai ulang { $server }?
settings-restart-done = Memulai ulang; dasbor kembali dalam satu atau dua menit
settings-shutdown = Matikan
settings-shutdown-hint = Mematikan server. Mulai lagi dengan tombol daya.
settings-shutdown-button = Matikan
settings-shutdown-title = Matikan { $server }?
settings-shutdown-done = Mematikan
step-power-restart = Memulai ulang…
step-power-shutdown = Mematikan…
plan-step-power-restart = Mulai ulang dalam beberapa detik
plan-step-power-shutdown = Matikan dalam beberapa detik
plan-power-restart = Berbagi dan aplikasi tidak tersedia hingga server kembali, biasanya dalam satu atau dua menit.
plan-power-shutdown = Berbagi, aplikasi, dan pencadangan berhenti hingga seseorang menghidupkan kembali server dengan tombol daya.
plan-power-apps-restart = Aplikasi ini berhenti dan memulai lagi: { $apps }
plan-power-apps-shutdown = Aplikasi ini berhenti: { $apps }

## Notification agents

alerts-title = Notifikasi
alerts-description = Di mana server memberi tahu Anda tentang kegagalan disk, kumpulan, pembaruan, dan aplikasi, selain dasbor ini dan komputer pasangan Anda.
alerts-add = Tambahkan layanan notifikasi
alerts-unavailable = Layanan notifikasi tidak dapat dimuat
alerts-none = Hanya dasbor dan komputer berpasangan yang diberitahukan
alerts-none-hint = Tambahkan email, aplikasi telepon seperti ntfy atau Pushover, atau obrolan sehingga Anda dapat mengetahui masalah saat jauh dari rumah.
alerts-test = Tes
alerts-test-sent = Tes dikirim melalui { $name }
alerts-test-failed = { $name } tidak dapat mengirimkan tes
alerts-saved = { $name } disimpan
alerts-removed = { $name } dihapus
alerts-remove = Hapus
alerts-save = Simpan
alerts-save-test = Simpan dan kirim tes
alerts-failing = Kegagalan
alerts-off = Mati
alerts-last-failed = pengiriman terakhir gagal: { $error }
alerts-kind = Melayani
alerts-name = Nama
alerts-optional = (opsional)
alerts-secret-kept = Disimpan; biarkan kosong untuk menyimpannya
alerts-min-level = Tingkat
alerts-level-info = Semuanya
alerts-level-success = Semuanya
alerts-level-warning = Peringatan dan kesalahan
alerts-level-error = Hanya kesalahan
alerts-events = Kirimkan saya
alerts-enabled = Kirim pemberitahuan
alerts-summary = Ringkasan harian
alerts-summary-hint = Kumpulan, disk, aplikasi, dan peringatan hari itu, sekali sehari, ke layanan yang ringkasan hariannya dicentang.
alerts-summary-never = Tidak pernah
alerts-summary-saved = Ringkasan harian di { $hour }
alerts-summary-off-saved = Tidak ada ringkasan harian
alerts-kind-smtp = E-mail
alerts-kind-ntfy = ntfy
alerts-kind-gotify = Gotifikasi
alerts-kind-pushover = penurut
alerts-kind-discord = Perselisihan
alerts-kind-telegram = Telegram
alerts-kind-slack = Kendur
alerts-kind-webhook = kait web
alerts-kind-smtp-hint = Mengirim email melalui server SMTP penyedia email Anda. Sebagian besar memerlukan kata sandi aplikasi daripada kata sandi biasa.
alerts-kind-ntfy-hint = Mendorong ke aplikasi ntfy di ponsel Anda. Pilih nama topik yang tidak akan ditebak oleh siapa pun, atau gunakan server ntfy Anda sendiri dengan token.
alerts-kind-gotify-hint = Mendorong ke server Gotify Anda sendiri. Buat aplikasi di sana dan tempel tokennya.
alerts-kind-pushover-hint = Mendorong ke aplikasi Pushover. Kunci pengguna Anda ada di pushover.net; buat aplikasi di sana untuk token.
alerts-kind-discord-hint = Posting ke saluran Discord. Di pengaturan saluran, buat webhook dan tempelkan alamatnya.
alerts-kind-telegram-hint = Mengirim dari bot Telegram. Buat satu dengan @Botfather, kirimkan pesan, lalu tempelkan tokennya dan obrolan Anda ID.
alerts-kind-slack-hint = Posting ke saluran Slack melalui webhook masuk.
alerts-kind-webhook-hint = Posting JSON (server, acara, level, judul, isi, waktu) ke alamat mana pun. Dengan sebuah rahasia, setiap permintaan membawa header X-Enzimos-Signature HMAC-SHA256.
alerts-field-host = server SMTP
alerts-field-port = Pelabuhan
alerts-field-security = Enkripsi
alerts-field-user = Nama Pengguna
alerts-field-password = Kata Sandi
alerts-field-from = Dari
alerts-field-to = Kepada (beberapa dipisahkan dengan koma)
alerts-field-server = pelayan
alerts-field-topic = Topik
alerts-field-token = Token
alerts-field-chat = Obrolan ID
alerts-field-url = Alamat
alerts-field-secret = Rahasia penandatanganan
alerts-security-starttls = MULAITLS (pelabuhan 587)
alerts-security-tls = TLS (pelabuhan 465)
alerts-security-none = Tidak ada (hanya relay lokal)
alerts-event-disks = Kesehatan disk
alerts-event-temperature = Suhu disk
alerts-event-smart = Tes CERDAS
alerts-event-burn-in = Pembakaran disk
alerts-event-pools = Kesehatan kolam renang
alerts-event-checks = Scrub dan pemeriksaan paritas
alerts-event-power = UPS dan listrik
alerts-event-network = Jaringan dan VPN
alerts-event-apps = Aplikasi
alerts-event-automation = Otomatisasi
alerts-event-replication = Replikasi
alerts-event-vms = Mesin virtual
alerts-event-updates = Pembaruan
alerts-event-backups = Cadangan
alerts-event-devices = Komputer berpasangan
alerts-event-system = Lainnya
alerts-event-summary = Ringkasan harian

## Logs, diagnostics, disk checks and burn-in

settings-logs-since = Dari
settings-logs-since-hour = Satu jam terakhir
settings-logs-since-day = Hari terakhir
settings-logs-since-boot = Sejak server dimulai
settings-logs-since-week = Minggu terakhir
settings-logs-since-all = Semuanya disimpan
settings-logs-search = Cari
settings-logs-search-hint = Kata-kata yang harus dicari
settings-logs-save = Simpan sebagai file
settings-diagnostics = Diagnostik
settings-diagnostics-hint = Satu file untuk dibagikan kepada seseorang yang membantu Anda: log, penyimpanan, laporan disk, dan versi. Nama, akun, nomor seri, dan alamat dihapus.
settings-diagnostics-download = Unduh
disk-checks-title = Pemeriksaan disk
disk-checks-description = Disk menguji dirinya sendiri saat masih berfungsi, dan server memperingatkan ketika disk menjadi terlalu panas.
disk-checks-unavailable = Pemeriksaan disk tidak dapat dimuat
disk-checks-short = Tes mandiri cepat
disk-checks-short-hint = Sekitar dua menit per disk; memeriksa elektronik disk dan sampel permukaannya.
disk-checks-long = Tes mandiri penuh
disk-checks-long-hint = Membaca seluruh disk; jam pada disk besar. Ini berjalan di latar belakang dan sedikit memperlambat disk.
disk-checks-temperatures = Peringatkan ketika disk mencapai (°C)
disk-checks-hdd-warning = Hard disk: hangat
disk-checks-hdd-critical = Hard disk: terlalu panas
disk-checks-ssd-warning = SSD: hangat
disk-checks-ssd-critical = SSD: terlalu panas
disk-checks-save = Simpan
disk-checks-saved = Pemeriksaan disk disimpan
disk-checks-not-saved = Pemeriksaan disk tidak disimpan
disk-smart-none = Disk ini tidak melaporkan data SMART
disk-smart-none-hint = Penutup USB dan disk virtual sering kali menyembunyikannya. Kesehatannya tidak bisa diawasi.
disk-temperature = Suhu
disk-hours = Dinyalakan
disk-hours-value = { $hours } jam
disk-years = { $years } tahun
disk-health = Kesehatan
disk-test-short = Jalankan tes cepat
disk-test-long = Jalankan tes penuh
disk-test-unsupported = Disk ini tidak dapat menjalankan pengujian mandiri.
disk-test-running = Tes mandiri sedang berjalan: { $remaining }% tersisa
disk-test-started-short = Tes mandiri cepat dimulai
disk-test-started-long = Tes mandiri penuh dimulai
disk-test-minutes = Disk diperkirakan memerlukan waktu { $minutes } menit.
disk-tests = Tes mandiri
disk-tests-none = Belum ada tes mandiri yang tercatat.
disk-test-kind = Tes
disk-test-result = Hasil
disk-test-at = Kapan
disk-test-hours = pada { $hours } jam
disk-attributes = { $count ->
    [one]1 atribut SMART
   *[other]{ $count } Atribut SMART
}
disk-attribute = Atribut
disk-attribute-value = Nilai
disk-attribute-worst = Terburuk
disk-attribute-threshold = Ambang
disk-attribute-raw = Mentah
burn-in = Terbakar
burn-in-why = Uji disk ini sebelum mempercayakannya dengan data
burn-in-why-hint = Disk baru atau bekas yang gagal paling sering terjadi pada minggu-minggu pertama. Sebuah burn-in menemukan itu sekarang.
burn-in-start = Bakar di…
burn-in-again = Bakar lagi…
burn-in-title = Bakar di { $model }
burn-in-explain = Server menulis dan membaca kembali seluruh disk, kemudian disk menjalankan pengujian mandiri penuh. Penghitung yang menunjukkan keausan dibandingkan sebelum dan sesudahnya. Anda dapat menggunakan server sementara itu; disk ini tidak dapat bergabung dengan kumpulan sampai habis.
burn-in-mode = Tes
burn-in-mode-write = Tulis dan periksa (menghapus disk)
burn-in-mode-read = Hanya baca (menyimpan apa yang ada di dalamnya)
burn-in-mode-write-hint = Empat pola di seluruh disk: sekitar { $hours } jam di sini, ditambah tes mandiri. Tes menyeluruh untuk disk baru.
burn-in-mode-read-hint = Membaca setiap blok satu kali: sekitar { $hours } jam, ditambah tes mandiri. Menemukan area yang tidak dapat dibaca tetapi bukan area yang lemah.
burn-in-confirm-write = Hapus dan bakar
burn-in-confirm-read = Mulai
burn-in-started-toast = Pembakaran dimulai; Anda akan diberitahu kapan itu berakhir
burn-in-phase-badblocks = Menguji setiap blok
burn-in-phase-smart = Menunggu tes mandiri penuh pada disk
burn-in-phase-done = Menyelesaikan
burn-in-started = Dimulai { $when } · { $mode }
burn-in-stop = Hentikan
burn-in-stop-title = Hentikan pembakaran?
burn-in-stopped-toast = Pembakaran berhenti
burn-in-result-passed = Pembakaran telah berlalu
burn-in-result-failed = Pembakaran gagal
burn-in-result-stopped = Burn-in berhenti sebelum akhir
burn-in-badge-passed = Melewati burn-in
burn-in-badge-failed = Pembakaran gagal
burn-in-badge-stopped = Dihentikan
burn-in-badge-running = Terbakar { $percent }%
burn-in-counter = Menangkal
burn-in-before = Sebelum
burn-in-after = Setelah
burn-in-bad-blocks = Blok buruk ditemukan
burn-in-counter-reallocated = Sektor yang diganti
burn-in-counter-pending = Sektor yang tidak stabil
burn-in-counter-uncorrectable = Sektor yang tidak dapat dibaca
burn-in-counter-crcErrors = Kesalahan kabel
burn-in-counter-mediaErrors = Kesalahan media
burn-in-smart-test = Tes mandiri penuh
burn-in-smart-passed = Lulus
burn-in-smart-failed = Gagal
burn-in-smart-unavailable = Tidak Tersedia
step-smart-test = Memulai tes mandiri…
step-burn-in-start = Memulai pembakaran…
step-burn-in-stop = Menghentikan pembakaran…
plan-step-smart-test = Mulai tes mandiri
plan-step-burn-in-start = Mulai burn-in di latar belakang
plan-step-burn-in-stop = Hentikan pembakaran
plan-burn-in-estimate = Sekitar { $hours } jam
plan-takes = Dibutuhkan
alerts-change = Ubah { $name }
alerts-remove-title = Hapus { $name }?
alerts-remove-body = Server berhenti mengirimkan notifikasi ke sana. Pengaturan dan rahasianya dihapus.
alerts-needs-fields = Isi kolom yang bukan opsional.
alerts-needs-event = Centang setidaknya satu hal untuk dikirim.
alerts-summary-needs-service = Tambahkan layanan terlebih dahulu
alerts-allow-lan = Izinkan jaringan lokal
alerts-allow-lan-warning = Memungkinkan pengiriman ke alamat LAN pribadi (RFC1918 / ULA), untuk ntfy, Gotify, webhook, atau relai email yang dihosting sendiri. Alamat loopback dan link-local tetap diblokir.
settings-maintenance-description = Log, cadangan, mulai ulang, dan matikan.
disk-checks-hdd = Hard disk
disk-checks-ssd = SSDs
disk-checks-temperature-hint = Peringatan hangat; terlalu panas adalah sebuah kesalahan.
disk-checks-warm = Hangat
disk-checks-hot = Terlalu panas
disk-checks-invalid = Suhu hangat harus di bawah terlalu panas, antara 25 dan 95 °C.
disk-test-quick = Cepat
disk-test-full = Penuh
disk-test-passed = Lulus
disk-test-just-now = Baru saja
disk-test-hours-ago = { $hours ->
    [one]Satu jam yang lalu
   *[other]{ $hours } jam yang lalu
}
disk-test-days-ago = { $days } hari yang lalu


## Power: UPS, power button, disk spin-down
power-title = Daya
power-description = Apa yang terjadi ketika listrik padam, apa yang dilakukan tombol daya, dan ketika hard drive dalam keadaan idle diistirahatkan.
power-unavailable = Pengaturan daya tidak tersedia
power-ups = UPS
power-ups-off-hint = UPS menjaga server tetap berjalan meskipun terjadi pemadaman listrik singkat dan membiarkannya mati dengan bersih sebelum baterainya habis.
power-ups-unreachable = Server tidak dapat menghubungi UPS
power-ups-state-mains = Pada daya listrik
power-ups-state-battery = Pada baterai
power-ups-state-low = Baterai lemah
power-ups-state-unknown = Negara tidak diketahui
power-ups-charge = { $n }% dikenakan biaya
power-ups-runtime = sekitar { $n } menit pada baterai
power-ups-badge-mains = Listrik
power-ups-badge-battery = Pada baterai
power-ups-badge-low = Baterai lemah
power-ups-badge-unknown = Tidak Diketahui
power-ups-badge-unreachable = Tidak dapat dijangkau
power-ups-shutting-down = Mematikan
power-ups-replace = Ganti baterai
power-ups-set-up = Mendirikan…
power-ups-change = Mengubah…
power-ups-title = UPS
power-ups-connection = Bagaimana server membaca UPS
power-ups-mode-off = Tidak ada UPS
power-ups-mode-usb = USB kabel
power-ups-mode-network = Melalui jaringan
power-ups-mode-off-hint = Server tidak mengawasi UPS.
power-ups-mode-usb-hint = Kabel USB UPS dicolokkan ke server ini. Sebagian besar model APC, CyberPower, dan Eaton berfungsi.
power-ups-mode-network-hint = Mesin lain (NAS, router, atau server lain) terhubung ke UPS dan membaginya dengan NUT.
power-ups-host = Mesin berbagi UPS
power-ups-port = Pelabuhan
power-ups-name = Nama UPS pada mesin itu
power-ups-name-hint = Seringkali “naik”. Pengaturan mesin lain menunjukkannya.
power-ups-user = Pengguna
power-ups-password = Kata Sandi
power-ups-rules = Matikan baterai
power-ups-rules-hint = Server dimatikan dengan bersih segera setelah semua ini tercapai. Aplikasi dan berbagi dihentikan terlebih dahulu.
power-ups-rule-charge = Saat baterai habis
power-ups-rule-runtime = Ketika baterai masih tersisa selama ini
power-ups-rule-after = Setelah menggunakan baterai untuk
power-ups-rule-off = Tidak pernah
power-ups-no-rule = Tanpa aturan, server terus berjalan sampai UPS sendiri memutus aliran listrik.
power-ups-computers = Komputer pada UPS yang sama
power-ups-computers-hint = Komputer yang dipasangkan ini disuruh dimatikan juga, sedikit sebelum server. Laptop yang dijalankan dengan baterainya sendiri tetap menyala.
power-ups-computers-none = Belum ada komputer yang dipasangkan.
power-ups-share = Bagikan UPS ini di jaringan
power-ups-share-hint = Mesin lain pada UPS yang sama dapat mengawasinya dan mematikannya tepat waktu (NUT, port 3493).
power-ups-share-server = pelayan
power-ups-share-ups = nama UPS
power-ups-share-after-save = Alamat dan kata sandi muncul di sini setelah Anda menyimpannya.
power-ups-save = Simpan
power-ups-saved = Pengaturan UPS disimpan
power-ups-turned-off = Server tidak lagi mengawasi UPS
power-button = Tombol daya
power-button-hint = Apa yang dilakukan pers singkat. Menahannya selalu mematikan server.
power-button-poweroff = Matikan
power-button-reboot = Mulai Ulang
power-button-ignore = Tidak ada
power-spin-down = Putar hard drive yang menganggur
power-spin-down-hint = Hard drive yang tidak digunakan menggunakan lebih sedikit daya dan bekerja lebih dingin. File pertama yang dibuka setelah istirahat membutuhkan waktu beberapa detik.
power-spin-down-none = Tidak ada hard drive yang perlu diputar; SSD tidak perlu istirahat.
power-spin-never = Tidak pernah
power-minutes = { $n } menit
power-hours = { $n ->
    [one]1 jam
   *[other]{ $n } jam
}
power-disk-default = Bawaan ({ $time })
power-disk-spin-down = Putar ke bawah untuk { $disk }
power-disk-asleep = Beristirahat
power-disk-refused = Drive ini tidak menerima pengatur waktu putaran bawah
power-save = Simpan pengaturan daya
power-saved = Pengaturan daya disimpan
power-not-saved = Setelan daya tidak disimpan
disk-asleep = Beristirahat

## Settings backup
config-backup = Cadangan pengaturan
config-backup-hint = Menyimpan akun, share, pool, aplikasi, dan notifikasi dalam satu file terenkripsi, sehingga disk sistem baru dapat diatur dengan cara yang sama. File di kumpulan tidak disertakan.
config-backup-download = Unduh…
config-backup-title = Unduh cadangan pengaturan
config-backup-intro = Pilih frasa sandi untuk mengenkripsi file. Anda memerlukannya untuk memulihkan; tidak ada yang bisa memulihkannya untuk Anda.
config-backup-passphrase = Frasa Sandi
config-backup-passphrase-hint = Setidaknya 12 karakter. Beberapa kata yang tidak berhubungan berfungsi dengan baik.
config-backup-confirm = Frase sandi lagi
config-backup-password = Kata sandi Anda saat ini
config-backup-short = Gunakan setidaknya 12 karakter.
config-backup-differ = Frasa sandinya tidak cocok.
config-backup-done = Cadangan pengaturan diunduh
config-backup-done-hint = Simpan di tempat lain selain server ini, beserta frasa sandinya.

## Restore at setup
setup-restore-question = Pindah dari disk sistem lama?
setup-restore = Pulihkan cadangan pengaturan
setup-restore-again = Pulihkan cadangan lagi
setup-restore-discard = Buang pemulihan yang belum selesai
setup-restore-discarded = Pemulihan yang belum selesai akan dibuang. Kolam renangnya tetap; bagiannya tidak aktif hingga Anda mengaturnya kembali. Siapkan server sekarang.
restore-title = Pulihkan cadangan pengaturan
restore-intro = Atur server ini seperti semula: akun, share, pool, aplikasi, dan notifikasi muncul kembali dari file.
restore-file = File cadangan pengaturan
restore-pick-file = Pilih file cadangan.
restore-passphrase = Frasa sandi cadangan
restore-read = Baca cadangan
restore-reading = Membaca…
restore-new-instead = Mulailah dari awal
restore-check-title = Pulihkan cadangan ini?
restore-check-intro = Disimpan di { $server }, { $date }.
restore-accounts = Akun
restore-admin = { $name } (administrator)
restore-pools = Kolam renang
restore-shares = Bagikan
restore-apps = Aplikasi
restore-notifications = Notifikasi
restore-ups = UPS
restore-none = Tidak Ada
restore-apply = Pulihkan
restore-restoring = Memulihkan…
restore-done-title = Pengaturan dipulihkan
restore-done-intro = Masuk dengan kata sandi lama akun Anda.
restore-apps-starting = { $apps } (dimulai, yang dapat memakan waktu beberapa menit)
restore-needs-attention = Membutuhkan perhatian Anda
restore-pair-again = Komputer yang dipasangkan dan server yang tertaut perlu dipasangkan lagi.
restore-sign-in = Masuk
restore-back = Kembali
restore-choose = Pilih berkas…
restore-no-file = Tidak ada file yang dipilih
power-drives = { $n ->
    [one]1 harddisk
   *[other]{ $n } hard drive
}
power-drives-own = { $n } dengan{ $n ->
    [one]pengaturannya sendiri
   *[other]pengaturan mereka sendiri
}
power-drives-resting = { $n } istirahat sekarang
power-disk-pool = Kolam { $pool }
power-ups-show = Tampilkan kata sandi
power-ups-hide = Sembunyikan kata sandi
power-ups-copy = Salin kata sandi
power-ups-copied = Kata sandi disalin
restore-connect-first = Hubungkan disk dari kumpulan Anda sebelum Anda memulai: kumpulan yang disknya tidak terhubung akan ditinggalkan, dengan bagiannya.
restore-pool-found = disk ditemukan
restore-pool-missing = disk tidak terhubung
restore-pool-array = adopsi lagi setelah pengaturan
restore-pool-restored = restored
restore-pool-skipped = tidak dipulihkan
restore-disks-missing = Disk { $pools } tidak terhubung
restore-disks-missing-hint = Hubungkan dan baca cadangannya lagi, atau pulihkan tanpa cadangan dan impor nanti dari Impor.
restore-pool-not-connected = Kumpulan { $pool } tidak dipulihkan karena disknya tidak terhubung. Hubungkan keduanya, lalu tambahkan dari Impor.
restore-array-again = Array { $pool } muncul kembali saat Anda mengadopsinya lagi dari Impor.
restore-pool-failed = Kumpulan { $pool } tidak dapat diimpor ({ $why }).
config-backup-done-file = Disimpan sebagai { $file }.
burn-in-badge-incomplete = Pembakaran tidak lengkap
burn-in-result-incomplete = Pembakaran tidak lengkap
restore-pool-other-system = digunakan oleh sistem lain
restore-pool-imported = sudah di sini
restore-pool-conflict = nama sudah digunakan
restore-pool-conflict-notice = Kumpulan berbeda dengan nama yang sama terhubung ({ $pools }). Putuskan sambungannya, lalu baca kembali cadangannya.
restore-pool-not-approved = Kumpulan { $pool } tidak diimpor karena tidak dipilih. Anda dapat menambahkannya nanti dari Impor.
restore-approve-title = Kumpulan terakhir digunakan oleh sistem lain
restore-approve-hint = Pastikan sistem lain dimatikan sebelum mengimpor kumpulan ini. Anda dapat mengimpornya nanti jika Anda tidak yakin.
restore-approve-pool = Impor { $pool }

## Network
net-title = Jaringan
net-description = Nama server, koneksinya ke jaringan rumah, dan cara Anda menjangkaunya dari tempat lain.
net-unavailable = Pengaturan jaringan tidak tersedia
net-name-title = Nama
net-name-hint = Komputer di jaringan rumah menjangkaunya sebagai { $host }.
net-rename = Ganti nama…
net-rename-title = Ganti nama servernya
net-rename-name = Nama baru
net-rename-hint = Huruf kecil, angka, dan tanda hubung, seperti “loteng”.
net-rename-effect-address = Dasbor berpindah ke nama baru; kamu masuk lagi disana.
net-rename-effect-certificate = Server mendapat sertifikat baru. Browser yang mempercayai browser lama memerlukan browser baru, yang ditawarkan di layar berikutnya.
net-rename-effect-devices = Komputer berpasangan yang aktif dialihkan secara otomatis; yang mati harus dipasangkan kembali.
net-renamed-title = Servernya sekarang { $name }
net-renamed-body = Buka dasbor di { $host }. Komputer berpasangan telah diberitahu.
net-renamed-ca = Jika browser Anda memercayai sertifikat lama, unduh sertifikat baru dan percayai dengan cara yang sama.
net-renamed-download = Unduh sertifikat baru
net-renamed-open = Buka { $host }
net-interfaces = Koneksi
net-interfaces-hint = Bagaimana server dicolokkan ke jaringan rumah Anda. Setelah perubahan, Anda memiliki waktu dua menit untuk menyimpannya, atau perubahan tersebut dibatalkan.
net-primary = Koneksi utama
net-settings = Pengaturan…
net-remove = Menghapus…
net-remove-title = Hapus { $name }?
net-kind-ethernet = Kabel
net-kind-wifi = Wi-Fi
net-kind-bond = Menjalin kedekatan
net-kind-bridge = Menjembatani
net-kind-vlan = VLAN
net-kind-wireguard = Penjaga Kawat
net-state-connected = Terhubung
net-state-connecting = Menghubungkan
net-state-disconnected = Tidak terhubung
net-state-unavailable = Tidak ada kabel
net-state-unmanaged = Dikelola di tempat lain
net-gbps = { $n } Gb/dtk
net-mbps = { $n } Mb/dtk
net-port-of = Bagian dari { $name }
net-ports = port { $ports }
net-vlan-on = VLAN { $id } pada { $parent }
net-auto = Otomatis
net-fixed = Tetap
net-off = Mati
net-address = Alamat
net-address-hint = Dengan awalannya, seperti 192.168.1.20/24.
net-gateway = Gerbang
net-dns = DNS server
net-dns-override = Server DNS (opsional)
net-dns-hint = Dipisahkan dengan koma. Kosong: milik router.
net-auto-hint = Router memberikan alamat (DHCP). Cadangan di sana agar tetap sama.
net-v6-off-hint = Server tidak akan menggunakan IPv6 pada koneksi ini.
net-mtu = MTU
net-mtu-hint = Kosong untuk otomatis. 9000 untuk frame jumbo, jika setiap perangkat di jaringan mendukungnya.
net-revert-note = Jika dasbor tidak dapat menjangkau server setelahnya, pengaturan lama akan kembali dengan sendirinya setelah dua menit.
net-address-title = Pengaturan { $name }
net-review-title = Ubah jaringan?
net-apply = Terapkan
net-applied = Terapan. Simpan perubahan dari halaman ini dalam waktu dua menit.
net-bond-add = Gunakan dua kabel secara bersamaan…
net-bond-title = Gunakan kabel bersama-sama ({ $name })
net-bond-mode = Mode
net-bond-active-backup = kegagalan
net-bond-lacp = Agregasi tautan (LACP)
net-bond-balance-alb = Penyeimbangan beban
net-bond-active-backup-hint = Satu kabel membawa lalu lintas; yang lain mengambil alih jika gagal. Bekerja dengan saklar apa pun.
net-bond-lacp-hint = Kabel bekerja sama untuk bandwidth yang lebih besar. Sakelar harus mendukung LACP dan mengaktifkannya untuk port ini.
net-bond-balance-alb-hint = Menyebarkan lalu lintas melalui kabel tanpa dukungan sakelar.
net-bond-members = Koneksi
net-vlan-add = Tambahkan VLAN…
net-vlan-title = Tambahkan VLAN
net-vlan-parent = Hidup
net-vlan-id = VLAN ID
net-vlan-id-hint = 1 hingga 4094, seperti yang diatur pada sakelar Anda.
net-share-title = Berbagi dengan VM dan aplikasi
net-share-description = Jembatan pada koneksi kabel memungkinkan mesin dan aplikasi virtual memiliki alamatnya sendiri di jaringan rumah.
net-share = Bagikan koneksi jaringan dengan VM dan aplikasi
net-share-on = Jembatan { $name } di { $port }.
net-share-off = Mati. VM menggunakan jaringan pribadinya sendiri.
net-share-title-dialog = Bagikan koneksi jaringan?
net-share-confirm = Berbagi
net-share-stop-title = Berhenti berbagi koneksi jaringan?
net-share-stop = Berhenti berbagi
net-pending-title = Simpan pengaturan jaringan baru?
net-pending-body = Berubah: { $what }. Jika Anda tidak menyimpannya, pengaturan lama akan muncul kembali di { $time }.
net-reconnecting = Menghubungkan kembali ke server…
net-keep = Menyimpan
net-undo = Urungkan
net-kept = Pengaturan jaringan baru disimpan
net-undone = Pengaturan jaringan lama kembali
net-decide-failed = Itu tidak berhasil
net-tailscale-title = Jangkau dari mana saja dengan Tailscale
net-tailscale-hint = Instal aplikasi Tailscale: server bergabung dengan tailnet Anda tanpa membuka port pada router.
net-tailscale-open = Dapatkan Skala Ekor…
plan-net-interface = Koneksi
plan-net-fixed = { $address }, gerbang { $gateway }
plan-net-bond = Menjalin kedekatan
plan-net-address-from = Mengambil alamat
plan-net-bridge = Menjembatani
plan-net-bridge-detail = Koneksi server di { $port } berpindah ke jembatan bersama ({ $name }).
plan-net-remove = Menghapus
plan-net-ports-back = { $ports } mendapatkan kembali koneksinya
plan-net-cuts-off = Koneksi ini membawa dashboard: terputus sesaat saat perubahan dilakukan.
plan-net-revert = Jika dasbor tidak dapat menjangkau server setelahnya, pengaturan lama akan muncul kembali setelah { $seconds } detik.

## VPN
vpn-title = VPN (Penjaga Kawat)
vpn-description = Jangkau server jauh dari rumah. Komputer yang dipasangkan terhubung secara otomatis; tambahkan ponsel dan laptop lain di sini.
vpn-unavailable = Pengaturan VPN tidak tersedia
vpn-off = Mati
vpn-off-hint = Aktifkan untuk mengakses dasbor, berbagi, dan aplikasi dari mana saja.
vpn-set-up = Mendirikan…
vpn-change = Mengubah…
vpn-on = Aktif pada { $endpoint }
vpn-reach-server = Rekan-rekan hanya menjangkau server ini.
vpn-reach-lan = Rekan mencapai server ini dan jaringan rumah ({ $networks }).
vpn-not-running = Tidak berjalan
vpn-router = Meneruskan port pada router Anda
vpn-router-hint = Teruskan UDP port { $port } di router Anda ke server ini, atau rekan-rekan tidak dapat terhubung dari luar.
vpn-add = Tambahkan ponsel atau laptop…
vpn-peer-name = Nama
vpn-peer-name-placeholder = telepon Anna
vpn-add-hint = Layar berikutnya menampilkan QR code untuk aplikasi WireGuard, satu kali.
vpn-add-create = Buat
vpn-added-title = Hubungkan { $name }
vpn-added-scan = Di aplikasi WireGuard, tambahkan terowongan dan pindai kode ini, atau impor file.
vpn-added-once = Kode ini menyimpan kunci pribadi perangkat. Itu hanya ditampilkan sekarang; server tidak menyimpannya.
vpn-added-download = Unduh filenya
vpn-added-done = Selesai
vpn-qr = QR code dengan konfigurasi WireGuard
vpn-peer-seen = terakhir terlihat { $when }
vpn-peer-never = tidak pernah terhubung
vpn-peer-paired = Komputer berpasangan
vpn-peer-remove = Hapus
vpn-peer-remove-title = Hapus { $name } dari VPN?
vpn-peer-removed = { $name } dihapus dari VPN
vpn-no-peers = Belum ada ponsel atau laptop
vpn-no-peers-hint = Tambahkan satu untuk mendapatkan QR code-nya.
vpn-settings-title = VPN
vpn-settings-save = Simpan
vpn-settings-saved = Pengaturan VPN disimpan
vpn-enabled = VPN aktif
vpn-endpoint = Alamat internet rumah Anda
vpn-endpoint-hint = Nama atau alamat panggilan telepon, misalnya nama DNS dinamis. Itu harus mencapai router Anda.
vpn-port = Pelabuhan
vpn-port-hint = Port UDP untuk meneruskan pada router. 51820 biasa saja.
vpn-lan = Jangkau jaringan rumah juga
vpn-lan-hint = Teman-teman juga bisa menggunakan printer, router dan perangkat lain di rumah, tidak hanya server ini.
plan-vpn-on = Aktif pada { $endpoint }:{ $port }
plan-vpn-off = Mati; setiap rekan terputus
plan-vpn-lan-yes = Ya, melalui server ini
plan-vpn-lan-no = Tidak, server ini saja
net-advanced = Lanjutan
net-rename-confirm = Ganti Nama
net-share-explain = Koneksi kabel server berpindah ke jembatan bersama, sehingga mesin virtual dan aplikasi dapat bergabung dengan jaringan rumah secara langsung.
net-share-effect-move = Server menyimpan alamatnya; router melihat perangkat yang sama.
net-share-effect-drop = Dasbor turun sejenak saat perubahan dilakukan.
net-share-effect-vms = VM dan aplikasi yang disetel ke “jaringan rumah” mendapatkan alamat dari router Anda.
vpn-peers = Ponsel dan laptop
vpn-peer-remove-button = Menghapus…
nav-automation = Otomatisasi

## Virtual machines

nav-vms = Mesin virtual
nav-system-devices = Perangkat sistem
vms-title = Mesin virtual
vms-description = { $count ->
    [0]Jalankan Windows, Linux dan sistem lain di server ini
   *[other]{ $running } dari { $count } berjalan
}
vms-machines = Mesin
vms-library = perpustakaan ISO
vms-new = VM baru
vms-unavailable = Mesin virtual tidak tersedia
vms-no-kvm = Server ini tidak dapat menjalankan mesin virtual
vms-none = Belum ada mesin virtual
vms-none-hint = Buat satu dari gambar penginstal di perpustakaan ISO.
vms-need-pool = Mesin virtual hidup di kumpulan. Buat kolam terlebih dahulu.
vms-jobs = Sedang Berlangsung
vms-templates = Templat
vms-templates-hint = Titik awal untuk VM baru. Templat tidak dapat dimulai.
vms-autostart-badge = Dimulai dengan server
vm-size = { $cpus ->
    [one]1 CPU
   *[other]{ $cpus } CPU
}· { $memory }
vm-state-running = Berjalan
vm-state-paused = Dijeda
vm-state-shuttingDown = Mematikan
vm-state-stopped = Mati
vm-state-crashed = Hancur
vm-state-unavailable = Tidak Tersedia
vm-os-windows11 = Windows 11
vm-os-linux = Linux
vm-os-generic = Sistem lainnya
vm-os-windows11-hint = UEFI dengan Secure Boot, TPM dan driver VirtIO
vm-os-linux-hint = Perangkat virtio cepat yang didukung oleh setiap distribusi saat ini
vm-os-generic-hint = Perangkat emulasi yang berfungsi tanpa driver tambahan
vm-template = Templat
vm-back = Kembali ke mesin virtual
vm-unavailable = Mesin virtual ini tidak tersedia
vm-tabs = Mesin virtual
vm-tab-overview = Ringkasan
vm-tab-console = Layar
vm-tab-hardware = Perangkat keras
vm-tab-snapshots = Jepretan
vm-tab-backups = Cadangan
vm-tab-logs = Log
vm-tab-settings = Pengaturan
vm-about = Tentang
vm-addresses = Alamat jaringan
vm-no-address = Belum ada alamat yang dilaporkan
vm-overview-stopped = Angka langsung muncul saat VM berjalan.
vm-change = Mengubah…
vm-remove = Hapus
vm-save = Simpan
vm-saved = Disimpan
vm-next = Berikutnya
vm-working = Bekerja…
vm-used-by = Digunakan oleh { $vms }
vm-rate = { $rate }/s
vm-plan-vm = Mesin virtual
vm-name = Nama
vm-name-hint = Huruf kecil, angka, dan tanda hubung, dimulai dengan huruf.
vm-name-invalid = Gunakan huruf kecil, angka, dan tanda hubung, dimulai dengan huruf.
vm-name-taken = Ada VM dengan nama ini.
vm-pool = Pool
vm-pool-hint = Disk VM, pengaturan firmware, dan TPM disimpan di sini, sehingga snapshot dan cadangan menyertakannya.
vm-deleted = { $name } telah dihapus

## Power

vm-action-start = Mulai
vm-action-shutdown = Matikan
vm-action-reboot = Mulai Ulang
vm-action-pause = Jeda
vm-action-resume = Lanjutkan
vm-action-force-off = Matikan paksa
vm-action-reset = Atur Ulang
vm-power-done-start = { $name } dimulai
vm-power-done-shutdown = { $name } sedang dimatikan
vm-power-done-reboot = { $name } dimulai ulang
vm-power-done-pause = { $name } dijeda
vm-power-done-resume = { $name } berjalan kembali
vm-power-done-force-off = { $name } dimatikan
vm-power-done-reset = { $name } telah disetel ulang
vm-power-failed = { $name } tidak menanggapinya
vm-force-off-title = Matikan paksa { $name }?
vm-force-off-body = Ini seperti mencabut kabel listrik. Pekerjaan yang belum disimpan di VM akan hilang, dan sistem filenya mungkin perlu diperiksa pada permulaan berikutnya.

## Live figures

vm-stat-cpu = CPU
vm-stat-cpu-detail = { $count ->
    [one]Dari CPU virtualnya
   *[other]Dari { $count } CPU virtualnya
}
vm-stat-memory = Ingatan
vm-stat-memory-detail = Dari { $total }
vm-stat-disk = Disk
vm-stat-disk-detail = Baca { $read }/dtk · tulis { $write }/dtk
vm-stat-network = Jaringan
vm-stat-network-detail = ↓ { $down }/dtk · ↑ { $up }/dtk

## Screen

vm-console-idle = Tidak terhubung
vm-console-connecting = Menghubungkan…
vm-console-connected = Terhubung
vm-console-closed = Terputus
vm-console-failed = Koneksi terputus
vm-console-off = VMnya mati
vm-console-lost = Koneksi ke layar VM terputus.
vm-console-stopped = Mulai VM untuk melihat layarnya.
vm-console-cad = Ctrl+Alt+Del
vm-console-fullscreen = Layar penuh
vm-console-reconnect = Hubungkan kembali
vm-console-hint = Layar diteruskan melalui koneksi aman dasbor. Klik untuk mengetik; kunci masuk ke VM sampai Anda mengklik di luar.

## Hardware

vm-hw-stop-first = Matikan VM untuk mengubah perangkat kerasnya. Saat dijalankan, Anda dapat mengubah drive CD/DVD, dan memori jika dapat disesuaikan.
vm-hw-processor = Prosesor dan memori
vm-hw-cpu-value = { $count ->
    [one]1 CPU maya
   *[other]{ $count } CPU virtual
}
vm-hw-topology = { $sockets } soket × { $cores } inti × { $threads } utas
vm-hw-pinned = disematkan ke { $cpus }
vm-hw-balloon-on = Dapat disesuaikan, dimulai dengan { $current }
vm-hw-balloon-off = Ukuran tetap
vm-hw-hugepages = Halaman besar
vm-hw-tpm-on = TPM 2.0
vm-hw-tpm-off = Tidak TPM
vm-hw-storage = Disk dan drive
vm-hw-disk-volume = { $id } · { $size }
vm-hw-disk-physical = { $id } · { $model }
vm-hw-disk-used = { $used } digunakan di kolam renang
vm-hw-grow = Tumbuh…
vm-hw-passthrough = Disk fisik
vm-hw-cdrom = drive CD/DVD
vm-hw-cdrom-empty = Kosong
vm-hw-cdrom-live = Mengganti disk saat VM berjalan seperti menukarnya di drive sebenarnya.
vm-hw-cdrom-add = Tambahkan penggerak
vm-hw-disk-add = Tambahkan disk
vm-hw-network = Jaringan
vm-hw-nic-add = Tambahkan adaptor jaringan
vm-hw-no-network = Tidak ada adaptor jaringan
vm-hw-mac-auto = MAC dipilih secara otomatis
vm-hw-passthrough-title = Perangkat yang dilewati
vm-hw-no-passthrough = Tidak ada perangkat PCI atau USB
vm-hw-pci-choose = Perangkat PCI…
vm-hw-usb-choose = USB perangkat…
vm-hw-rom = ROM { $rom }
vm-hw-folders = Folder bersama
vm-hw-folders-hint = Server berbagi VM dapat dipasang dengan virtiofs.
vm-hw-no-folders = Tidak ada folder bersama
vm-hw-folder-add = Tambahkan folder bersama
vm-hw-folder-mount = Pasang tag { $tag }
vm-hw-read-only = Hanya Baca
vm-hw-apply = Terapkan
vm-hw-done = { $name } telah diubah
vm-hw-cpu-title = Prosesor { $name }
vm-hw-memory-title = Memori { $name }
vm-hw-firmware-title = Firmware { $name }
vm-hw-disk-resize = Kembangkan disknya
vm-hw-disk-remove = Hapus disk ini dari { $name }?
vm-hw-cdrom-title = drive CD/DVD
vm-hw-cdrom-remove = Hapus drive ini?
vm-hw-nic-title = Adaptor jaringan
vm-hw-nic-remove = Hapus adaptor jaringan ini?
vm-hw-pci-title = Perangkat PCI untuk { $name }
vm-hw-usb-title = USB perangkat untuk { $name }
vm-hw-folder-remove = Berhenti membagikan folder ini?
vm-firmware = Firmware
vm-firmware-bios = BIOS
vm-firmware-uefi = UEFI
vm-firmware-uefiSecureBoot = UEFI dengan Secure Boot
vm-tpm = TPM 2.0
vm-tpm-hint = TPM yang ditiru, disimpan bersama disk VM. Windows 11 membutuhkannya.
vm-cpu-sockets = Soket
vm-cpu-cores = Inti
vm-cpu-threads = Utas per inti
vm-cpu-total = { $count ->
    [one]1 CPU maya
   *[other]{ $count } CPU virtual
}
vm-cpu-total-host = { $count ->
    [one]1 CPU maya
   *[other]{ $count } CPU virtual
}dari { $host } server ini
vm-cpu-invalid = Masukkan bilangan bulat minimal 1.
vm-cpu-pinning = Sematkan ke host CPU
vm-cpu-pinning-hint = Opsional: pilih CPU host { $count }, satu per CPU virtual ({ $chosen } dipilih). Tanpa menyematkan, server menjadwalkannya dengan bebas.
vm-cpu-chip = Inti { $core }, soket { $socket }
vm-cpu-unpin = Jangan sematkan
vm-memory-max = Memori (GiB)
vm-memory-host = Server ini memiliki { $total }; { $free } gratis sekarang.
vm-memory-balloon = Memori yang dapat disesuaikan
vm-memory-balloon-hint = Server dapat mengambil kembali memori yang tidak digunakan oleh VM.
vm-memory-current = Memori awal (GiB)
vm-memory-live = Diterapkan ke VM yang sedang berjalan sekaligus.
vm-memory-hugepages = Halaman besar
vm-memory-hugepages-hint = Memori lebih cepat untuk tamu yang menuntut. Dicadangkan saat VM berjalan; tidak dengan memori yang dapat disesuaikan.
vm-disk-kind = Baik
vm-disk-kind-volume = Disk virtual baru di kumpulan
vm-disk-kind-physical = Seluruh disk fisik
vm-disk-size = Ukuran (GiB)
vm-disk-size-hint = Spasi di { $pool } hanya digunakan saat VM menulis.
vm-disk-grow-hint = Disk hanya bisa tumbuh. Kembangkan partisi di dalam VM setelahnya.
vm-disk-format = Format gambar
vm-disk-format-hint = Digunakan pada kumpulan btrfs. Kumpulan ZFS selalu menggunakan volume.
vm-format-raw = Mentah (tercepat)
vm-format-qcow2 = qcow2
vm-disk-physical = Disk
vm-disk-physical-hint = VM dapat membaca dan mengubah semua yang ada di dalamnya.
vm-disk-physical-none = Tidak ada disk yang gratis: disk dalam kumpulan, disk sistem, dan disk yang diimpor tidak dapat diberikan ke VM.
vm-disk-bus = Koneksi
vm-bus-virtio = VirtIO (tercepat)
vm-bus-sata = SATA (berfungsi tanpa driver)
vm-bus-scsi = VirtIO SCSI
vm-net-mode = Jaringan
vm-net-nat = Jaringan pribadi (NAT)
vm-net-lan = Jaringan rumah
vm-net-bridge = Menjembatani
vm-net-lan-on = Jaringan rumah melalui { $iface }
vm-net-bridge-on = Jembatan { $bridge }
vm-net-nat-hint = VM menjangkau internet melalui server. Tidak ada apa pun di jaringan rumah yang dapat menjangkau VM.
vm-net-lan-hint = VM mendapatkan alamatnya sendiri dari router Anda. Servernya sendiri tidak dapat menjangkaunya dengan cara ini; perangkat lain bisa.
vm-net-bridge-hint = VM bergabung dengan jembatan jaringan yang ada di server.
vm-net-interface = Antarmuka kabel
vm-net-uplink = { $name } (koneksi server)
vm-net-bridge-name = Menjembatani
vm-net-model = Kartu jaringan
vm-nic-virtio = VirtIO (tercepat)
vm-nic-e1000e = Intel e1000e (berfungsi tanpa driver)
vm-net-mac = MAC alamat
vm-net-mac-hint = Biarkan kosong untuk memilih satu secara otomatis.
vm-pci-hint = Perangkat dalam satu grup IOMMU hanya dapat diberikan ke VM bersama-sama, jadi memilih salah satu akan memilih grupnya. Rencananya mencantumkan hal lain yang perlu diketahui.
vm-pci-group = Grup IOMMU { $id }
vm-pci-no-group = Tidak dalam grup IOMMU
vm-pci-rom = ROM Opsi (vBIOS)
vm-pci-rom-none = Kartu itu milik sendiri
vm-pci-rom-hint = Beberapa GPU memerlukan file ROM untuk memulai di VM. Unggah ROM di perpustakaan ISO.
pci-kind-gpu = GPU
pci-kind-audio = Audio
pci-kind-usb = USB pengontrol
pci-kind-network = Jaringan
pci-kind-storage = Penyimpanan
pci-kind-bridge = Menjembatani
pci-kind-other = Lainnya
pci-no-driver = tidak ada pengemudi
pci-host-use = Server membutuhkannya: itu { $use }
vm-usb-none = Tidak ada perangkat USB yang terhubung.
vm-usb-detail = { $id } di port { $port }
vm-usb-hint = Perangkat yang dipilih cocok dengan ID-nya, sehingga perangkat mengikuti VM ke port mana pun. VM masih dimulai ketika dicabut.
vm-folder-share = Berbagi
vm-folder-tag = Tag pemasangan
vm-folder-tag-hint = Di Linux: mount -t virtiofs { $tag } /mnt

## Snapshots and copies

vm-snap-title = { $count ->
    [0]Tidak ada snapshot
    [one]1 cuplikan
   *[other]{ $count } cuplikan
}
vm-snap-description = Sebuah snapshot menjaga disk, pengaturan firmware, TPM dan konfigurasi seperti sekarang.
vm-snap-none = Ambil snapshot sebelum mencoba sesuatu yang berisiko.
vm-snap-used = Menggunakan { $used }
vm-snap-while-running = Diambil saat berlari
vm-snap-take = Ambil cuplikan
vm-snap-take-title = Cuplikan { $name }
vm-snap-taken = Cuplikan { $name } diambil
vm-snap-label = Label
vm-snap-label-placeholder = Sebelum pembaruan
vm-snap-running-hint = VM sedang berjalan: snapshotnya seperti pemadaman listrik secara tiba-tiba. Matikan dulu biar bersih.
vm-snap-rollback = Putar kembali
vm-snap-rollback-title = Putar { $name } kembali?
vm-snap-rollback-hint = VM kembali ke keadaan semula di { $when }. Perubahan sejak saat itu hilang.
vm-snap-rollback-later = { $count ->
    [one]Snapshot yang lebih baru juga dihapus.
   *[other]Snapshot { $count } yang lebih baru juga dihapus.
}
vm-snap-rolled-back = { $name } dibatalkan
vm-snap-delete-title = Hapus cuplikan ini?
vm-snap-deleted = Cuplikan dihapus
vm-copies-title = Salinan
vm-copies-hint = Klon adalah VM baru dengan disk yang sama. Templat adalah titik awal untuk VM baru.
vm-copies-template-hint = VM baru yang dibuat dari templat ini dimulai sebagai salinannya.
vm-copies-clone = Klon
vm-copies-clone-hint = VM baru dengan alamat jaringan dan identitas baru.
vm-copies-clone-button = Klon…
vm-copies-clone-title = Klon { $name }
vm-copies-template = Simpan sebagai templat
vm-copies-template-row-hint = Salinan yang tidak dapat dimulai, untuk membuat lebih banyak VM seperti ini.
vm-copies-template-button = Simpan sebagai templat
vm-copies-template-title = Templat dari { $name }
vm-copies-from-template = VM baru dari templat ini
vm-copies-from-template-hint = Ini dimulai dengan disk dan perangkat keras templat ini.
vm-copies-new-vm = VM baru…
vm-copies-as-template = Jadikan itu templat
vm-copies-as-template-hint = Templat tidak dapat dimulai; VM baru dibuat dari mereka.
vm-copies-done = { $name } telah dibuat
vm-copies-dependents = Terbuat dari yang ini: { $vms }
vm-copies-dependents-hint = Mereka berbagi blok disknya, sehingga VM ini tidak dapat dihapus saat masih ada.

## Backups

vm-backup-title = Cadangan
vm-backup-description = Salinan disk VM, pengaturan firmware, TPM dan konfigurasi pada kumpulan, dengan SHA-256 untuk setiap file.
vm-backup-schedule-off = Tidak ada pencadangan terjadwal
vm-backup-schedule-daily = Setiap hari pukul { $hour } ke kolam “{ $pool }”, menjaga { $keep }
vm-backup-schedule-weekly = Setiap { $day } di { $hour } ke kolam “{ $pool }”, menjaga { $keep }
vm-backup-schedule-hint = Server yang mati pada saat itu akan menyusul ketika dimulai.
vm-backup-schedule-title = Pencadangan terjadwal { $name }
vm-backup-schedule-on = Cadangkan sesuai jadwal
vm-backup-schedule-saved = Jadwal disimpan
vm-backup-frequency = seberapa sering
vm-backup-daily = Setiap hari
vm-backup-weekly = Setiap minggu
vm-backup-weekday = Hari
vm-backup-hour = Waktu
vm-backup-keep = Cadangan untuk disimpan
vm-backup-pool = Pool
vm-backup-pool-hint = Cadangan masuk ke kumpulan data vm-backup kumpulan ini.
vm-backup-same-pool = Cadangan pada kumpulan VM itu sendiri akan hilang bersama kumpulan tersebut. Pilih kolam lain jika Anda punya.
vm-backup-physical = Disk fisik yang diberikan ke VM tidak dicadangkan.
vm-backup-now = Cadangkan sekarang
vm-backup-now-title = Cadangkan { $name }
vm-backup-started = Mencadangkan { $name }
vm-backup-list = { $count ->
    [0]Tidak ada cadangan
    [one]1 cadangan
   *[other]{ $count } cadangan
}
vm-backup-none = Belum ada cadangan.
vm-backup-where = Di kolam “{ $pool }” · { $size }
vm-backup-incomplete = Tidak lengkap
vm-backup-files = { $count ->
    [one]1 file dan SHA-256-nya
   *[other]{ $count } file dan SHA-256-nya
}
vm-backup-restore = Memulihkan…
vm-backup-restore-title = Pulihkan cadangan
vm-backup-restore-hint = Memulihkan VM seperti pada { $when }, sebagai VM baru.
vm-backup-restore-name-hint = Gunakan nama baru, atau hapus VM asli terlebih dahulu untuk memulihkannya dengan namanya sendiri.
vm-backup-restore-started = Memulihkan { $name }
vm-backup-delete-title = Hapus cadangan ini?
vm-backup-deleted = Cadangan dihapus
vm-job-backup = Mencadangkan { $vm }
vm-job-restore = Memulihkan { $vm }

## Settings

vm-settings-start = Mulai
vm-settings-autostart = Mulailah dengan server
vm-settings-autostart-on = Dimulai dengan server
vm-settings-autostart-off = Tidak dimulai dengan server
vm-settings-autostart-hint = VM dimulai secara berurutan, yang terendah terlebih dahulu, setelah penyimpanan server siap.
vm-settings-autostart-detail = Pesan { $order }, lalu tunggu { $delay } detik sebelum VM berikutnya
vm-settings-start-title = Mulai { $name }
vm-settings-order = Memesan
vm-settings-order-hint = Yang lebih rendah dimulai terlebih dahulu.
vm-settings-delay = Tunggu setelahnya (detik)
vm-settings-delay-hint = Sebelum memulai VM berikutnya.
vm-settings-about = Tentang VM ini
vm-settings-no-description = Tidak ada deskripsi
vm-settings-description = Deskripsi
vm-settings-description-title = Deskripsi
vm-settings-created = Dibuat { $when }
vm-settings-is-template = Ini adalah templat
vm-settings-make-template = Konversikan ke templat
vm-settings-is-template-hint = Ubah kembali menjadi VM untuk memulainya.
vm-settings-make-template-hint = VM ini sendiri yang menjadi templatnya; tidak ada yang disalin. Itu tidak dapat dimulai lagi, dan VM baru dibuat darinya.
vm-settings-template-do = Mengubah
vm-settings-template-undo = Buat VM
vm-settings-template-do-title = Ubah { $name } menjadi templat?
vm-settings-template-undo-title = Ubah { $name } kembali menjadi VM?
vm-settings-danger = Hapus
vm-settings-delete = Hapus komputer virtual ini
vm-settings-delete-hint = Disk virtual dan snapshot-nya akan dihapus. Disk fisik yang diberikan padanya tidak diubah. Cadangan disimpan.
vm-settings-delete-button = Hapus VM
vm-settings-delete-title = Hapus { $name }?
vm-logs-empty = Belum ada yang dicatat.
vm-logs-refresh = Segarkan

## New VM

vm-create-title = Mesin virtual baru
vm-create-step = Langkah { $step } dari { $count }: { $name }
vm-create-steps = Tangga
vm-create-step-os = Sistem
vm-create-step-basics = Nama dan pemasang
vm-create-step-cpu = Prosesor dan memori
vm-create-step-storage = Disk
vm-create-step-network = Jaringan
vm-create-no-pool = Buat kumpulan terlebih dahulu: mesin virtual hidup di kumpulan.
vm-create-no-library = Tambahkan gambar penginstal ke perpustakaan ISO terlebih dahulu, atau buat VM dengan drive kosong.
vm-library-open = Buka perpustakaan ISO
vm-create-iso = Gambar pemasang
vm-create-no-iso = Tidak ada (drive kosong)
vm-create-iso-hint = Dari perpustakaan ISO.
vm-iso-downloading-name = { $name } (mengunduh)
vm-create-drivers-offer = Windows memerlukan driver VirtIO untuk disk dan jaringan cepat.
vm-create-drivers-download = Unduh itu
vm-create-drivers-downloading = Mengunduh driver VirtIO ke perpustakaan. Mereka terpasang sebagai drive kedua.
vm-create-drivers-ready = Driver VirtIO dilampirkan sebagai drive kedua.
vm-create-more-later = Penyematan, halaman besar, passthrough, dan folder bersama ada di tab Perangkat Keras VM setelah ada.
vm-create-virtio-windows = Windows Setup melihat disk VirtIO hanya setelah Anda memuat driver dari drive VirtIO (“Muat driver”).
vm-create-drives = Drive CD/DVD: { $isos }
vm-create-review = Buat { $name }?
vm-create-confirm = Buat komputer virtual
vm-created = { $name } telah dibuat

## ISO library

vm-lib-title = perpustakaan ISO
vm-lib-setup-title = Siapkan perpustakaan ISO
vm-lib-setup-hint = Gambar penginstal dan ROM GPU disimpan dalam kumpulan data di kumpulan.
vm-lib-need-pool = Buat kolam terlebih dahulu.
vm-lib-setup = Mendirikan
vm-lib-setup-pool-hint = Perpustakaan adalah kumpulan data vm-library di kumpulan ini.
vm-lib-ready = Pustaka ISO sudah siap
vm-lib-images = { $count ->
    [0]Gambar pemasang
    [one]1 gambar penginstal
   *[other]{ $count } gambar pemasang
}
vm-lib-description = Disimpan di { $dataset }
vm-lib-empty = Perpustakaannya kosong
vm-lib-empty-hint = Unggah ISO dari komputer ini atau unduh berdasarkan alamatnya.
vm-lib-upload = Unggah ISO
vm-lib-download = Unduh
vm-lib-download-title = Unduh ISO
vm-lib-url = Alamat
vm-lib-file-name = Simpan sebagai
vm-lib-file-name-hint = Huruf, angka, titik dan garis, diakhiri dengan .iso.
vm-lib-sha = Diharapkan SHA-256 (opsional)
vm-lib-sha-hint = Dari halaman unduh. Pengunduhan gagal jika gambarnya berbeda.
vm-lib-progress = { $received } dari { $total }
vm-lib-verifying = Memeriksa SHA-256…
vm-lib-downloading = Mengunduh
vm-lib-failed = Gagal
vm-lib-uploading = Mengunggah: { $sent } dari { $total }
vm-lib-uploaded = { $name } telah ditambahkan
vm-lib-upload-failed = { $name } tidak ditambahkan
vm-lib-iso-invalid-name = { $name } bukan nama file .iso yang diterima perpustakaan
vm-lib-rom-invalid-name = { $name } bukan file .rom
vm-lib-source = Dari
vm-lib-roms = { $count ->
    [0]GPU ROM
    [one]1 GPU ROM
   *[other]{ $count } GPU ROM
}
vm-lib-roms-hint = File Option ROM (vBIOS) untuk GPU pass-through yang memerlukan satu, 2 KiB hingga 4 MiB.
vm-lib-roms-empty = Tidak ada file ROM
vm-lib-rom-upload = Unggah ROM
vm-lib-remove-title = Hapus { $name }?
vm-lib-remove-body = File dihapus dari perpustakaan.
vm-lib-remove-failed = File tersebut tidak dihapus

## System devices

devices-sys-title = Perangkat sistem
devices-sys-description = Perangkat keras yang dapat diberikan server ke mesin virtual
devices-sys-save = Lamar di permulaan berikutnya…
devices-sys-save-title = Ubah cara server dimulai?
devices-sys-saved = Disimpan. Mulai ulang server untuk menerapkannya.
devices-sys-restart = Pengaturan ini berlaku ketika server dimulai ulang.
devices-sys-status = Virtualisasi
devices-sys-iommu-on = IOMMU aktif
devices-sys-iommu-off = IOMMU mati
devices-sys-iommu-on-hint = { $count } Grup IOMMU. Perangkat dapat dilewati.
devices-sys-on = Hidup
devices-sys-off = Mati
devices-sys-cpu = Prosesor
devices-sys-kvm-on = Virtualisasi perangkat keras aktif.
devices-sys-iommu-option = Izinkan VM menggunakan perangkat keras server ini secara langsung
devices-sys-iommu-option-hint = Diperlukan untuk memberikan kartu grafis atau pengontrol ke VM. Membutuhkan VT-d (atau AMD-Vi) di firmware.
devices-sys-pci = Perangkat PCI
devices-sys-pci-hint = Ikat perangkat ke vfio-pci saat boot sehingga driver server sendiri tidak akan menggunakannya, hal yang dibutuhkan sebagian besar GPU. Perangkat dalam satu grup diikat menjadi satu.
devices-sys-pci-none = Tidak ada perangkat PCI yang dapat dicantumkan.
devices-sys-group-together = { $count } perangkat terikat bersama
devices-sys-bind = Ikat { $name } ke vfio-pci saat boot
devices-sys-usb = USB perangkat
devices-sys-usb-hint = Berikan satu perangkat USB ke VM di tab Perangkat Kerasnya. Untuk memberikan pengontrol USB secara keseluruhan, ikat di atas.
devices-sys-isolate = CPU isolasi
devices-sys-isolate-hint = Jauhkan pekerjaan server dari CPU yang dipilih, sehingga VM yang dipasangi pin dapat berjalan tanpa gangguan. Server menyimpan sisanya.
devices-sys-isolated = CPU { $cpus } disimpan untuk VM; server menyimpan { $left }.
devices-sys-isolated-none = Tidak ada CPU yang disimpan untuk VM.
devices-sys-advanced = Lanjutan
devices-sys-acs = penggantian ACS
devices-sys-acs-warning = Membagi kelompok IOMMU yang dibentuk oleh dewan. Hal ini melemahkan isolasi antar perangkat: VM dapat menjangkau memori perangkat yang tetap berada di server. Gunakan hanya jika Anda memahami dan menerimanya.
devices-sys-acs-hint = Gunakan hanya ketika perangkat yang ingin Anda lewati berbagi grup dengan sesuatu yang dibutuhkan server.
devices-sys-acs-unsupported = Tidak tersedia: kernel server tidak menyertakan patch override ACS.

workloads-title = Aplikasi dan mesin virtual
workloads-summary = { $apps } dari { $appsTotal } aplikasi dan { $vms } dari { $vmsTotal } VM berjalan
overview-vms = Mesin virtual
overview-vms-summary = { $vms } dari { $vmsTotal } berjalan
weekday-0 = Senin
weekday-1 = Selasa
weekday-2 = Rabu
weekday-3 = Kamis
weekday-4 = Jumat
weekday-5 = Sabtu
weekday-6 = Minggu
vm-bus-short-virtio = Kebajikan
vm-bus-short-sata = SATA
vm-bus-short-scsi = VirtIO SCSI

## Progress of VM operations
step-changing = Mengubah…
step-start = Mulai…
step-shutdown = Meminta tamu untuk mematikan…
step-force-off = Mematikannya…
step-reboot = Memulai ulang…
step-reset = Menyetel ulang…
step-pause = Menjeda…
step-resume = Melanjutkan…
step-deleting = Menghapus…
step-snapshotting = Mengambil foto…
step-restoring = Kembali ke cuplikan…
step-copying = Penyalinan…
step-writing = Menulis pengaturan boot…
step-signing = Membangun kembali dan menandatangani image kernel…
vm-confirm-shutdown = Matikan { $name }?
vm-confirm-reboot = Mulai ulang { $name }?
vm-confirm-pause = Jeda { $name }?
vm-confirm-body = Sistem tamu diminta untuk melakukan ini sendiri, seolah-olah tombol dayanya ditekan.
vms-machines-heading = Mesin
vms-library-line = { $count ->
    [one]1 gambar penginstal
   *[other]{ $count } gambar pemasang
}· { $free } gratis
vm-os-on-pool = { $os } di kolam renang { $pool }
vm-logs-title = Catatan
vm-logs-hint = Log teknis dari layanan virtualisasi, terbaru terakhir.
vm-create-choose = Pilih salah satu untuk melanjutkan.
vm-cpu-count = CPU virtual
vm-cpu-topology = Soket, inti dan benang
vm-settings-stop-first = Matikan VM terlebih dahulu.
vm-settings-delete-type = Ketik { $name } untuk mengonfirmasi
vm-snap-stop-to-roll-back = Matikan VM untuk memutar kembali ke snapshot.
vm-lib-download-from = Unduh dari alamat…
vm-lib-details = Detail
vm-lib-in-use = Digunakan oleh { $vms }; hapus di sana terlebih dahulu untuk menghapusnya
vm-lib-retry = Coba Lagi
vm-lib-retry-failed = { $name } tidak dapat diunduh lagi
vm-lib-failed-unknown = Pengunduhan berhenti tanpa alasan.
devices-sys-screen-title = Berikan grafik milik server ke VM?
devices-sys-screen-warning = Layar server akan tetap hitam setelah restart. Kelola hanya dari dasbor ini.
devices-sys-screen-confirm = Tetap mengikatnya

## Review fixes
vm-pci-console-confirm = Layar server sendiri tetap gelap saat VM ini berjalan
vm-pci-console-confirm-hint = Perangkat yang Anda pilih menampilkan layar server. Kelola server dari dasbor ini saat VM berjalan.
vms-foreign-title = { $count ->
    [one]VM di { $pool } dari tempat lain
   *[other]{ $count } VM di { $pool } dari tempat lain
}
vms-foreign-hint = { $vms }. Mereka tidak digunakan sampai Anda mengimpornya: { $reason }
vms-foreign-import = Impor…
vms-foreign-import-title = Impor VM di { $pool }?
vms-foreign-imported = VM yang diimpor
step-importing-vms = Pengimporan…

smart-intro = Kumpulan pintar memungkinkan Anda memilih perlindungan untuk setiap folder. Kolam klasik menggunakan satu tata letak.
smart-safe = Aman
smart-superSafe = Sangat aman
smart-fast = Cepat
smart-safe-help = Menyimpan dua salinan pada disk yang berbeda. Dengan kedua salinan yang sehat, file dapat bertahan pada satu disk yang gagal.
smart-superSafe-help = Menyimpan tiga salinan pada disk yang berbeda. Dengan semua salinan yang sehat, file dapat bertahan pada dua disk yang gagal.
smart-fast-help = Tidak ada perlindungan. Satu disk yang gagal dapat membuat Anda kehilangan setiap folder Fast.
