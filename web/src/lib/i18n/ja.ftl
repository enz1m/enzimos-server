# enzimOS Server web UI, English.

app-name = enzimOS サーバー

## Sign-in and setup

setup-title = このサーバーをセットアップする
setup-intro = 管理者アカウントを作成します。セットアップ コードは、サーバーに接続されたモニターに表示されます。
setup-code = セットアップコード
setup-name = ユーザー名
setup-name-hint = 小文字、数字、-、_
setup-password = パスワード
setup-password-hint = 少なくとも 12 文字
setup-password-confirm = パスワードを繰り返してください
setup-submit = 管理者の作成
setup-passwords-differ = パスワードが異なります。
login-title = { $server } にサインインする
login-name = ユーザー名
login-password = パスワード
login-submit = サインイン
login-code-title = 認証コードを入力してください
login-code-intro = 認証アプリを開き、{ $server } のコードを入力します。
login-code = 6桁のコードまたはリカバリコード
login-code-submit = 続行
login-back = 戻る
sign-out = サインアウト

## Errors, by API error code

error-wrong-credentials = 名前またはパスワードが間違っています。
error-wrong-code = コードが間違っています。
error-too-many-attempts = 試行回数が多すぎます。 { $seconds } 秒後にもう一度お試しください。
error-sign-in-expired = 時間がかかりすぎました。再度サインインします。
error-password-too-short = 少なくとも 12 文字を使用してください。
error-invalid-name = 文字で始まる小文字、数字、-、_ を使用してください。
error-forbidden = そのコードはサーバーの画面上のコードではありません。
error-already-set-up = このサーバーにはすでに管理者がいます。代わりにサインインしてください。
error-unreachable = サーバーが応答していません。
error-generic = 問題が発生しました ({ $code })。

## Navigation

nav-overview = 概要
nav-notifications = 通知
nav-group-system = システム

## Overview

overview-title = 概要
overview-subtitle = { $server } · { $uptime } に立候補
stat-cpu = プロセッサー
stat-cpu-detail = { $count ->
    [one]1コア
   *[other]{ $count } コア
}· { $load }をロードします
stat-memory = メモリ
stat-memory-detail = { $used }/{ $total }
stat-network = ネットワーク
stat-network-value = ↓ { $down }/秒
stat-network-detail = ↑ { $up }/秒を送信しました
stat-uptime = のために走っています
stat-storage = ストレージ
stat-storage-detail = { $used }/{ $size } の{ $count ->
    [one]1つのプール
   *[other]{ $count } プール
}
stat-storage-none = まだプールはありません
overview-apps = アプリ
overview-apps-all = すべてのアプリ
overview-app-open = { $name } を開く
overview-app-start = { $name } を開始
overview-app-stop = { $name } を停止してください
overview-pools = プール
overview-pools-all = プールの管理
overview-pool-free = { $free } は { $size } から解放されます
overview-disks-all = すべてのディスク
overview-disks-summary = { $count ->
    [one]ディスク1枚
   *[other]{ $count } ディスク
}、{ $healthy } 健康
overview-disks-fine = 注意が必要なディスクはありません
disks-title = ディスク
disks-description = このサーバー内のすべてのディスクと、それについて SMART が報告する内容。
disks-empty = ディスクが見つかりません。
disks-unavailable = ディスクの詳細は現在入手できません。
disk-subtitle = { $device } · { $size } { $transport } { $kind }{ $temperature ->
    [none] {""}
   *[other]{" "}· { $temperature } °C
}
disk-kind-hdd = ハードディスク
disk-kind-ssd = SSD
health-good = 健康
health-attention = 注意が必要です
health-failing = 失敗しました
health-unknown = SMART データがありません
notifications-title = 通知
notifications-empty = 新しいことは何もありません。ディスクの警告やその他のイベントがここに表示されます。
notifications-mark-read = すべて既読としてマークする
notification-unread = 未読

## Durations

uptime-days = { $days ->
    [one]1日
   *[other]{ $days }日
}, { $hours ->
    [one]1時間
   *[other]{ $hours }時間
}
uptime-hours = { $hours ->
    [one]1時間
   *[other]{ $hours }時間
}、{ $minutes }分
uptime-minutes = { $minutes }分

## Common

cancel = キャンセル
close = 閉じる
loading = 読み込み中…
name-hint = 小文字、数字、-、_
name-invalid = 小文字で始めてください。その場合は、小文字、数字、-、_ を使用してください。

## Storage and users navigation

nav-group-storage = ストレージ
nav-disks = ディスク
pools-view = 表示
pools-tab = プール ({ $count })
disks-tab = ディスク ({ $count })
nav-pools = プール
nav-shares = 株式
nav-snapshots = スナップショット
nav-import = インポート
nav-files = ファイル
nav-users = ユーザー
storage-unavailable = ストレージ情報が利用できません

## Reviewing a change

change-review = レビュー
change-back = 戻る
change-planning = ディスクをチェックしています…
change-running = 働く…
change-review-again = もう一度見直してください
change-failed-unchanged = 何も変わりませんでした。もう一度確認して、サーバーが現在何を検出しているかを確認してください。
change-failed-partial = 変更が開始されましたが、不完全である可能性があります。ディスクを確認し、もう一度確認してください。
change-failed-unknown = 変化はまだ終わっていない。結果を確認して、もう一度見直してください。
step-checking-disks = ディスクがレビューしたものであることを確認しています…
step-creating = 作成…
step-importing = 読み取り専用でインポート中…
step-mounting = 読み取り専用でマウントしています…
step-merging = フォルダーを結合しています…
step-sharing = 共有中…
step-unsharing = 株式を停止しています…
step-unmounting = アンマウント中…
step-configuring = 設定中…
step-erasing = パリティディスクを消去しています…
step-formatting = フォーマット中…
step-syncing = パリティを計算します。大容量ディスクでは何時間もかかる場合があります…
step-replacing = 交換中…
step-resilvering = データを新しいディスクにコピーします。これには何時間もかかる場合があります…
step-balancing = すべてを再度ミラーリングします…
step-replace-format = 新しいディスクをフォーマットしています…
step-replace-rebuild = パリティからファイルを再構築します。これには何時間もかかる場合があります…
step-replace-check = 再構築されたファイルを確認しています…
step-replace-sync = パリティを更新しています…
plan-erases = これらのディスク上のすべてが消去されます。シリアル番号が使用するディスクと一致していることを確認してください。
plan-erases-parity = { $serial } 上の古い Unraid パリティは消去されます。データ ディスク上のファイルには触れません。シリアル番号が使用するディスクと一致していることを確認してください。
plan-erases-replace = { $serial } 上のすべてが消去されます。交換されるディスクには書き込まれません。
plan-erases-disk = 消去すると、{ $disk } 上のパーティション テーブルとファイル システムの署名が削除されるため、ディスクを再利用できるようになります。そのファイルはもう開くことができず、これを元に戻すこともできません。データ自体はまだ回復できる可能性があります。 { $disk } が消去しようとしているディスクであることを確認してください。
plan-from-parity = パリティの最終更新日は { $when } でした。それ以降に { $serial } 上のファイルに加えられた変更は失われます。
plan-replaces = 置き換えます
plan-replacement = 新しいディスク
plan-old-missing = 欠落
plan-old-missing-disk = ディスクがありません
plan-from-parity-never = パリティがまだ最新の状態になっていないため、ファイルをすべて再構築することはできません。
plan-from-parity-failed = 最後のパリティ更新が失敗したため、より最近の変更も失われる可能性があります。
plan-replace-encrypted = 新しいディスクも暗号化されます。アレイは引き続き同じ Unraid パスフレーズでロックを解除します。
plan-name = 名前
plan-layout = レイアウト
plan-layout-value = { $layout } ({ $kind })
plan-step-zfs-import = プールを読み取り専用でインポートする
plan-step-zfs-mount = ファイル システムを読み取り専用で開きます。暗号化されたものはロックされたままになります
plan-step-share-folders = 各最上位フォルダーを読み取り専用で共有します
plan-step-unraid-mount = 各データ ディスクを読み取り専用で開きます
plan-step-unraid-merge = ディスク上の各フォルダーを 1 つのビューに結合します
plan-step-lvm-activate = ボリューム グループを開き、すべてのボリュームを読み取り専用にします。
plan-step-lvm-mount = 各ボリュームのファイル システムを読み取り専用で開きます。読み取り専用ループデバイスを介した VM ディスク
plan-step-parity-untouched = パリティディスクはそのままにしておきます
plan-step-unshare = フォルダーの共有を停止する
plan-step-unmount = ディスクを閉じます。彼らは何も変わらない
plan-step-array-mount = 起動するたびに、各データ ディスクを読み書き可能に開きます。
plan-step-array-merge = ディスクを 1 つのプールに結合します。新しいファイルは空き容量が最も多いディスクに保存されます
plan-step-array-shares = 各最上位フォルダーを共有する
plan-step-parity-erase = 古いパリティディスクを消去する
plan-step-parity-format = SnapRAID パリティ用にフォーマットします
plan-step-parity-config = すべてのデータディスクを保護します
plan-step-parity-sync = パリティを今すぐ計算し、毎晩再度計算します
plan-step-replace-zfs = 古いディスクの代わりに新しいディスクを追加します
plan-step-replace-resilver = 他のディスクからそこにデータをコピーします。これが完了するまで、プールには 2 番目のコピーがないため、他のディスクは接続したままにしておきます
plan-step-replace-btrfs = 他のディスクから新しいディスクにデータをコピーします
plan-step-replace-balance = すべてが再度ミラーリングされていることを確認してください
plan-step-replace-format = 古いディスクの代わりに新しいディスクをフォーマットします
plan-step-replace-rebuild = パリティからファイルを再構築する
plan-step-replace-check = 再構築されたファイルのパリティをチェックする
plan-step-replace-sync = パリティを更新する
plan-adopts = これらのディスクに書き込むと、Unraid のパリティが期限切れになります。ここで設定するまで、アレイにはパリティがありません。ディスクは後で Unraid に戻すことができますが、Unraid はそのパリティを再構築する必要があります。
plan-writes-nothing = これらのディスクには何も書き込まれません。いつでも元のシステムに戻すことができます。
plan-keeps-files = ファイルはそのままの場所に残ります。シェアだけが残ります。
plan-capacity = 使用可能なスペース
plan-path = 場所
plan-disks = { $count ->
    [one]ディスク1枚
   *[other]{ $count } ディスク
}
plan-untouched = { $count ->
    [one]そのまま放置
   *[other]そのまま放置({ $count })
}
plan-commands = コマンド

## Disks

disks-page-title = ディスク
disks-page-description = サーバー内のすべてのディスクとその上にあるもの。古いデータが含まれるディスクは、消去した場合にのみ書き込まれます。
disks-unused-title = プールの準備完了
disks-unused-description = ディスクが空になり、新しいプールの準備が整いました。
disks-in-use-title = 使用中
disks-foreign-title = 未使用、古いデータあり
disks-foreign-description = プールまたはディスクをインポートしてファイルを読み取り専用で開くか、ディスクを消去してプールで使用します。ここには消去しない限り何も書き込まれません。
disk-identity-shared = その ID は一意ではない (2 番目の名前空間またはパス) ため、消去したりプール内で使用したりすることはできません
disk-line = { $device } · { $size } · { $transport }
disk-unnamed = 名前のないディスク
disk-erase = ディスクを消去…
disk-erase-why = このディスクを消去します
disk-erase-hint = まだ古いデータが残っています。消去するとパーティション テーブルとファイル システムの署名が削除されるため、ディスクを再利用できるようになります。
disk-erase-title = { $disk }を消去しますか?
disk-erase-confirm = ディスクの消去
disk-erase-done = { $disk } が消去されました
role-empty = 未使用
role-system = システム
role-pool = プール{ $pool }
role-zfs = ZFS プール { $pool }
role-unraid-data = アンレイドデータ · { $filesystem }
role-unraid-data-encrypted = 非レイドデータ · 暗号化された { $filesystem }
role-unraid-data-locked = 非RAIDデータ · 暗号化
role-unraid-parity = アンレイドパリティ
role-unraid-flash = アンレイドフラッシュ
role-proxmox = Proxmox LVM
role-plain = { $filesystem }
role-plain-labelled = { $filesystem } “{ $label }”
role-unknown = 不明
role-in-use = 使用中
role-note-zfs-host = 最後に使用したのは { $host } です

## Pools

pools-title = プール
pools-description = クラシック プールは、1 つのレイアウトを使用してディスクを結合します。ファイルのバックアップを別に保管してください。
pools-new = 新しいプール
pools-none = まだプールはありません
pools-none-hint = { $count ->
    [one]1 つの未使用ディスクがプール用に準備されています。
   *[other]{ $count } 未使用のディスクをプールに使用できるようになりました。
}
pools-none-no-disks = 空のディスクを追加するか、古いデータが含まれるディスクを「ディスク」の下に削除して、プールを作成します。
pool-summary = { $kind } · { $layout } ·{ $disks ->
    [one]ディスク1枚
   *[other]{ $disks } ディスク
}
pool-usage = { $used }/{ $size } が使用されました
pool-name = 名前
pool-filesystem = ファイルシステム
pool-layout = レイアウト
pool-disks = { $count ->
    [one]ディスク
   *[other]ディスク (少なくとも { $count })
}
pool-create-confirm = { $count ->
    [one]1 ディスクを消去して作成
   *[other]{ $count } ディスクを消去して作成する
}
pool-created = プール { $name } が作成されました
pool-review-title = { $count ->
    [one]1 つのディスクを消去して「{ $name }」を作成しますか?
   *[other]{ $count } ディスクを消去して「{ $name }」を作成しますか?
}
kind-zfs = ZFS
kind-btrfs = btrfs
kind-array = 採用アレイ
layout-independent = パリティなし
layout-snapraid = SnapRAIDパリティ
array-no-parity = パリティなし
array-no-parity-hint = ディスクに障害が発生すると、その上のファイルが失われます。古いパリティディスクは使用されません。
array-unprotected = 保護されていない
array-parity-setup = パリティを設定してください…
array-parity-snapraid = SnapRAIDパリティによる保護
array-parity-synced = パリティの最終更新日 { $when }
array-parity-not-synced = パリティはまだ計算されていません
array-parity-title = { $name } のパリティを設定します
array-parity-intro = SnapRAID は古いパリティ ディスクにパリティを保持し、毎晩更新します。 1 つのディスクに障害が発生した場合、最後の更新時の状態でファイルを再構築できます。それ以降の変更は保護されません。そのディスク上の Unraid のパリティは消去されます。
array-parity-review = パリティディスクを消去してSnapRAIDを設定しますか?
array-parity-confirm = 消去してパリティを設定する
array-parity-done = { $name } は SnapRAID パリティによって保護されています
pool-locked = 暗号化されたディスクはロックされています
pool-locked-hint = 再起動するたびにディスクがロックされます。ロックを解除するまで、{ $name } 上のファイル、共有、およびスケジュールされたチェックは利用できません。
pool-unlock = ロックを解除…
pool-unlock-title = { $name }のロックを解除する
pool-unlock-body = Unraid でアレイを開始するために使用するパスフレーズを入力します。保存されていません。
pool-unlock-confirm = ロック解除
pool-disk-missing-title = ディスクがありません · { $serial }
pool-disk-missing = Missing: 接続されていない、または検出されていません。
pool-disk-risk = { $name } には、置き換えられるまで 2 番目のコピーがありません。
pool-disk-risk-array = { $name } のファイルは、置き換えられるまで使用できません。そのファイルはパリティから再構築されます。
pool-size-locked = ロック解除後に表示されるサイズ
pool-checks = 小切手
import-adopt-incomplete-title = アレイを採用できません
pool-replace = 交換する…
pool-replace-title = プール { $name } を置き換えますか？
pool-replace-intro = { $old } will be replaced.プールは、そのデータを他のディスクから新しいディスクにコピーします。
pool-replace-intro-array = { $old } が置き換えられます。そのファイルはパリティから新しいディスク上に再構築されます。
pool-replace-with = と置き換えます
pool-replace-no-disk = 少なくとも交換するディスクと同じサイズの空のディスクを接続します。
pool-replace-review = 新しいディスクを消去して交換しますか?
pool-replace-confirm = 消去して置き換える
pool-replaced = { $name } のディスクが交換されました
pool-degraded-unprotected = ディスクがありません
pool-degraded-unprotected-hint = このプールにはコピーやパリティが保持されないため、ディスクを再構築できません。ファイルにアクセスするには、再接続します。
check-scrub = スクラブ
check-sync = パリティ更新
check-schedule = { $check }のスケジュール
check-schedule-daily = 毎日
check-schedule-weekly = 毎週
check-schedule-monthly = 毎月
check-schedule-off = オフ
check-schedule-saved = スケジュールを保存しました
check-now = 今すぐチェック
check-started = 始めました。バックグラウンドで実行され続けます。
check-running = 実行中…
check-never = まだ実行されていません
check-next = 次 { $when }
check-due-now = 今期限
check-due-days = in { $days ->
    [one]1日
   *[other]{ $days }日
}
check-last-ok = 最終実行 { $when }: 問題なし
check-last-repaired = 最終実行 { $when }: 破損したデータが修復されました
check-last-failed = 最終実行 { $when }: 失敗しました
check-failed = 失敗
check-repaired = 修理済み
layout-single = 単一ディスク
layout-mirror = 鏡
layout-raidz1 = RAIDZ1
layout-raidz2 = RAIDZ2
layout-single-hint = 冗長性がない: ディスクに障害が発生すると、そのファイルは失われます。
layout-mirror-hint = すべてのディスクには完全なコピーが保持されます。 1 つのディスクに障害が発生しても、残りのディスクはすべて存続します。
layout-raidz1-hint = ディスク 1 枚分のパリティ。 1 つのディスクに障害が発生しても存続します。
layout-raidz2-hint = ディスク 2 枚分のパリティ。 2 台のディスクに障害が発生しても存続します。
health-pool-online = 健康
health-pool-degraded = 劣化した
health-pool-faulted = 障害が発生しました
health-pool-unavailable = 利用不可
health-pool-locked = ロックされています
dataset-new = 新しいデータセット
dataset-new-in = { $pool } の新しいデータセット
dataset-name = 名前
dataset-hint = データセットは、メディアや写真などの独自のスナップショットを含むフォルダーです。
dataset-create-confirm = 作成
dataset-created = データセット { $name } が作成されました

## Shares

shares-title = 株式
shares-description = \\{ $server } にあるコンピューターからユーザーが開くフォルダー。共有が誰でも公開されている場合を除き、ユーザーはサーバー アカウントを使用してサインインします。 NFS とマークされた共有は、リストしたコンピュータから開くこともできます。
shares-new = 新しいシェア
shares-none = まだ何も共有されていません
shares-none-hint = データセットを共有すると、ユーザーは自分のコンピューターからデータセットを開くことができます。
shares-none-no-datasets = まずプールとデータセットを作成します。
share-name = 名前
share-name-hint = ネットワーク上で人々が目にする名前。
share-dataset = データセット
share-access = 誰が開けられるのか
share-access-for = { $user } のアクセス
access-none = アクセス不可
access-read = 読む
access-write = 読み書き
share-nobody = まだ誰もいません
share-anyone = ネットワーク上の誰でも
share-anyone-badge = 誰でも
share-anyone-summary-read = 誰でも閲覧できます
share-anyone-summary-write = 誰でも編集できます
share-anyone-warning-read = ネットワーク上の誰でも、パスワードなしでこれらのファイルを開いてコピーできます。一部の Windows PC はパスワードなしの共有を拒否します。そこでは共有パスワードが引き続き機能します。
share-anyone-warning-write = ネットワーク上の誰でも、訪問者の電話を含め、パスワードなしでこれらのファイルを変更または削除できます。スナップショットを使用すると、ファイルを取り戻すことができます。
plan-guest-read = ネットワーク上の誰でもパスワードなしでこの共有を読み取ることができます。
plan-guest-write = ネットワーク上の誰でも、パスワードなしでこの共有内のファイルを変更および削除できます。
share-access-summary-read = { $user } は表示できます
share-access-summary-write = { $user } は編集できます
share-read-only = 読み取り専用
share-edit = { $name }を共有する
share-save = 保存
share-saved = { $name } を共有保存しました
share-remove = 共有を停止する
share-remove-title = { $name } の共有をやめますか?
share-removed = { $name } は共有されなくなりました
share-tm = Time Machineのバックアップに使用
share-tm-badge = タイムマシン
share-tm-no-writer = 少なくとも 1 人に読み取りと書き込みを許可して、バックアップできるようにします。
share-tm-hint = ネットワーク上の Mac は、Time Machine 設定でこの共有を見つけます。この共有を編集できるユーザーはその共有にバックアップでき、お互いのバックアップを確認できるため、各 Mac でバックアップの暗号化をオンにします。
share-tm-limit = すべてのバックアップ用のスペース (GB)
share-tm-limit-hint = 共有全体を使用するには、空のままにしておきます。 Time Machine は古いバックアップがいっぱいになると削除します。
share-tm-limit-invalid = 少なくとも 10 の整数を使用するか、空のままにしてください
share-nfs = NFS を通じて共有することもできます
share-nfs-badge = NFS
share-nfs-summary = NFS: { $clients }
share-nfs-clients = それをマウントする可能性のあるコンピューター
share-nfs-clients-hint = スペースで区切られた 1 つ以上のアドレス。 192.168.1.0/24 は、192.168.1.1 から 192.168.1.254 までのすべてのデバイスを意味します。
share-nfs-clients-invalid = 192.168.1.20 や 192.168.1.0/24 などのアドレスまたはネットワークを使用します。インターネット上のすべてのアドレスと共有することは許可されていません。
share-nfs-read-only = NFS 以降は読み取り専用
share-nfs-warning = NFS にはパスワードがなく、上記のユーザーを無視します。 NFS での読み取り専用がオンになっていない限り、Wi-Fi のゲストを含む、これらのアドレスにあるすべてのデバイスが共有を開いてファイルを変更できます。 NFS に書き込まれたファイルは、個人ではなく共有グループに属します。
share-nfs-mount = Linux コンピューターでは、次のようにマウントします。
## Snapshots

snapshots-title = スナップショット
snapshots-description = スナップショットにはデータセットの以前のバージョンが保持されるため、削除または変更されたファイルを戻すことができます。
snapshots-dataset = データセット
snapshots-no-datasets = データセットを作成してスナップショットを取得します。
snapshots-schedule = スケジュール
snapshots-schedule-hint = サーバーの現地の時間と曜日に自動的に取得されます。保持する数を超えた場合は、最も古いものが削除されます。
snapshots-schedule-for = { $dataset } のスナップショット
snapshots-change = 変化
snapshots-off = 自動スナップショットはありません
snapshots-keep-hint = それぞれ何個保持するか。 0 はその種類をオフにし、自動スナップショットを削除します。
snapshots-save = 保存
snapshots-saved = スケジュールを保存しました
snapshots-list = { $count ->
    [one]1 スナップショット
   *[other]{ $count } スナップショット
}
snapshots-none = まだスナップショットはありません
snapshots-latest = 最新の{ $count }を表示しています
snapshots-unavailable = スナップショットは使用できません
keep-hourly = { $count } 時間ごと
keep-daily = 毎日{ $count }
keep-weekly = { $count } 毎週
keep-monthly = { $count } 毎月
kind-label-hourly = 毎時
kind-label-daily = 毎日
kind-label-weekly = 毎週
kind-label-monthly = 毎月
snapshot-manual = マニュアル
snapshot-take = スナップショットを撮る
snapshot-take-confirm = スナップショットを撮る
snapshot-name = 名前
snapshot-name-hint = 掃除前の様子など。手動スナップショットが自動的に削除されることはありません。
snapshot-taken = スナップショット { $name } が撮影されました

## Import

import-title = ディスクをインポートする
import-description = Unraid、TrueNAS、または Proxmox のディスク。読み取り専用でインポートしても何も変更されないため、いつでも古いシステムに戻すことができます。 Unraid配列も採用できるので、ここに書き込むこともできます。
import-none = インポートするものがありません
import-none-hint = 別のシステムのディスクを接続すると、ここに表示されます。
import-unraid-found = 非RAIDアレイ { $name }
import-lvm-found = Proxmox ストレージ { $name } (LVM)
import-zfs-found = ZFS プール { $name }
import-counts = { $data ->
    [one]データディスク1枚
   *[other]{ $data } データ ディスク
}{ $missing ->
    [0] {""}
   *[other]{" ("}{ $missing } がありません{")"}
}{ $untouched ->
    [0] {""}
    [one]{" · 1 パリティディスク"}
   *[other]{" · "}{ $untouched } パリティ ディスク
}{ $gone ->
    [0] {""}
    [one]{"・パリティディスク1枚(未接続)"}
   *[other]{" · "}{ $gone } パリティ ディスク (未接続)
}
import-untouched = そのまま放置
import-read-only = 読み取り専用
import-shared-as = { $shares } として読み取り専用で共有
import-show = 読み取り専用でインポートする
import-show-title = { $name } を読み取り専用でインポートしますか?
import-shown = { $name } は読み取り専用でインポートされました
import-release = 輸入を停止する
import-release-title = { $name } のインポートを停止しますか?
import-released = { $name } はインポートされなくなりました
import-note-last-used-by = 最後に使用したのは { $value } です
import-note-parity-untouched = 読み取り専用でインポートするとパリティ ディスクは変更されないため、アレイは Unraid に対して有効なままになります。
import-note-flash-shares = フラッシュ ドライブには共有 { $value } がリストされています。
import-note-incomplete = プールのすべてのディスクが接続されているわけではありません。
import-note-pool-state = ZFS はプールを { $value } として報告します。
import-note-unsupported-features = プールは、このサーバーがまだサポートしていない ZFS 機能を使用しています。
import-note-name-taken = このサーバーにはすでに { $value } という名前のプールがあります。
import-note-zfs-status = { $value }
import-note-lvm-volumes = 各ボリュームは独自の読み取り専用共有になります。ルートは Proxmox システム自体であり、VM またはコンテナー ディスクごとに 1 つあります。 vm-101 の番号は、Proxmox の VM の ID です。 part2 は 2 番目のパーティションです。
import-note-system-pool = これは TrueNAS 自身のシステム ディスクであり、ファイルではありません。ファイルは他のプールにあるため、通常はこれをインポートする必要はありません。
import-note-missing-disks = 配列に欠落しています: { $value }
import-adopt = 読み書きを採用…
import-adopt-title = { $name } 読み書きを採用
import-adopt-intro = Unlike a read-only import, this server writes to the array: its data disks become one pool and each top-level folder becomes a share.ファイルはそのまま残ります。設定するまでパリティはありません。
import-adopt-unwell = { $disks }{ $count ->
    [one]エラーを報告しています。
   *[other]エラーを報告しています。
}パリティがないと、ディスクに障害が発生すると、そのディスク上のファイルが失われます。最初にそれらを別の場所にコピーするか、採用直後にパリティを設定します。
import-adopt-review = 配列を { $name } として採用しますか?
import-adopt-confirm = 採用する
import-adopted = アレイはプール { $name } になりました
import-missing = ない
import-not-connected = 接続されていません
import-dataset-locked = 暗号化・ロックされています。ロックを解除するまで、そのファイルは表示されません。
import-dataset-locked-children = 暗号化・ロックされています。そのファイルと{ $children ->
    [one]内部のデータセット
   *[other]{ $children } データセット内部
}ロックを解除するまで表示されません。
import-dataset-unlock = ロックを解除…
import-dataset-unlock-title = { $name }のロックを解除する
import-dataset-unlock-passphrase = このデータセットに設定したパスフレーズを入力します。そのファイルは読み取り専用共有になります。ディスク上は何も変わりません。パスフレーズは保存されないため、サーバーの再起動後に再度入力します。
import-dataset-unlock-key = このデータセットは生成されたキーを使用します。 TrueNAS からエクスポートしたキー ファイルを選択するか (データセット › キーのエクスポート)、キー (64 文字、0 ～ 9 および a ～ f) を貼り付けます。そのファイルは読み取り専用共有になります。ディスク上は何も変わりません。キーは保存されないため、サーバーの再起動後に再度入力します。
unlock-key = 鍵
unlock-key-file = キーファイルを選択してください…
unlock-key-file-wrong = このファイルには { $name } のキーがありません。
unlock-key-file-unreadable = このファイルは TrueNAS キー ファイルではありません。
unlock-key-file-chosen = { $name } から
unlock-key-hint = 64 文字、0 ～ 9 および a ～ f
unlock-dataset-passphrase-hint = 大文字と小文字が区別され、8 文字以上
import-system-badge = TrueNAS システム
import-missing-parity = パリティディスクが接続されていません。輸入や採用には必要ありません。
import-unusable = 使用不可
import-missing-missing = アレイの構成で名前が付けられていますが、接続されていません。
import-missing-zfs = 採用されたアレイでは使用できない ZFS を保持します。
import-missing-reiserfs = ReiserFS を保持していますが、このサーバーは読み取ることができません。
import-missing-unrecognised = 内容が認識されない{ $detail ->
    [none] .
   *[other]: { $detail }。
}
import-adopt-incomplete = アレイの構成名を採用するには、すべてのディスクにアレイの構成名が必要です。不足しているディスクを接続するか、読み取り専用でインポートして他のディスク上のファイルを確認します。
import-encrypted = 暗号化されたディスク
import-encrypted-hint = ロックされています。 Unraid パスフレーズの入力を求められます。
import-unlocked-read-only = ロック解除された読み取り専用
import-unlocked-read-write = 養子縁組のためにロックが解除されました
import-lock = ロック
import-locked = ディスクが再びロックされました
import-unlock = ロック解除
import-unlock-title = { $name }のロックを解除する
import-unlock-import = Unraid でアレイを開始するために使用するパスフレーズを入力します。ディスクは読み取り専用で開かれます。彼らは何も変わりません。パスフレーズは保存されません。キー ファイルはまだサポートされていません。
import-unlock-adopt = Unraid でアレイを開始するために使用するパスフレーズを入力します。ディスクは、採用のために読み書き可能にオープンされています。パスフレーズは保存されないため、再起動するたびに再度入力することになります。キー ファイルはまだサポートされていません。
unlock-passphrase = パスフレーズ
unlock-passphrase-hint = Unraid で入力したとおりに大文字と小文字が区別されます。
plan-missing-disks = { $count ->
    [one]{ $disks } が見つからないか使用できないため、そのファイルは表示されません。
   *[other]{ $disks } が見つからないか使用できないため、それらのファイルは表示されません。
}

## Users

users-title = ユーザー
users-description = あなたのアカウント、およびこのサーバーを使用できるすべてのユーザー。
users-everyone = みんな
users-add = 新規ユーザー
user-name = 名前
user-role = 役割
user-password = パスワード
user-password-hint = 少なくとも 12 文字
user-password-title = { $name } のパスワードを設定します
user-password-save = パスワードを設定する
user-password-set = { $name } のパスワードを設定しました
user-remove = 削除
user-remove-title = { $name } を削除しますか?
user-remove-body = サインインしたり、共有を開いたりすることはできなくなります。彼らのファイルは残ります。
user-added = { $name } が追加されました
user-removed = { $name } が削除されました
user-you = あなた
role-admin = 管理者
role-member = メンバー
snapshot-auto-hourly = 時間ごとのスナップショット
snapshot-auto-daily = 毎日のスナップショット
snapshot-auto-weekly = 週次スナップショット
snapshot-auto-monthly = 月次スナップショット

## Account and share passwords

nav-account = アカウント
account-title = アカウント
account-description = サインイン、2 段階サインイン、パスワードの共有。
account-shares-title = 株式
account-yours = あなたのアカウント
account-signed-in = 今サインインしています
account-password-hint = このダッシュボードにサインインするには
account-password-title = サインインパスワードを変更する
account-password-current = 現在のパスワード
account-password-new = 新しいパスワード
account-password-sessions = ここではサインインしたままになります。あなたがサインアウトしているのと同じように、他のすべてのブラウザーとデバイスがサインインしています。
account-password-changed = サインインパスワードが変更されました
account-totp = 2 段階のサインイン
account-totp-hint = サインインでは、携帯電話の認証アプリからのコードも要求されます
account-totp-on-badge = オン
account-totp-off-badge = オフ
account-totp-short = 2 段階のサインイン
account-totp-turn-on = オンにする
account-totp-turn-off = 消す
account-totp-on-title = 2 段階サインインを有効にする
account-totp-scan = このコードを認証アプリでスキャンし、表示される 6 桁のコードを入力します。
account-totp-qr = QR code 認証アプリ用
account-totp-manual = または、次のキーをアプリに入力します。
account-totp-codes-title = リカバリコードを保存してください
account-totp-codes-body = 携帯電話を紛失した場合でも、各コードで 1 回サインインできます。安全な場所に保管してください。表示されるのは今だけです。
account-totp-codes-saved = 私は彼らを救った
account-totp-off-title = 2 段階サインインをオフにしますか?
account-totp-off-body = 認証アプリからコードを入力します。サインインではパスワードのみが求められます。
account-totp-off-done = 2 段階サインインがオフになっています
share-password = 共有パスワード
share-password-why = ファイル共有では、サインイン パスワードよりも安全性が低いため、共有では別のパスワードが使用されます。
share-password-none = 未設定のため、共有を開くことができません
share-password-none-short = 共有パスワードなし
share-password-set = 設定 · アクセス権のある共有を開きます
share-password-set-self = オープンできる株式の設定・
share-password-generate = 生成する
share-password-choose = 選ぶ…
share-password-choose-title = 共有パスワードを選択してください
share-password-save = 保存
share-password-turn-off = 消す
share-password-generated-title = 新しい共有パスワード
share-password-generated-body = コンピューターが共有へのサインインを要求する場合は、{ $name } という名前のこのパスワードを使用します。今だけ表示されています。
share-password-copy = コピー
share-password-copied = コピーされました
share-password-copy-failed = ここではコピーできません。代わりにパスワードを選択してください。
share-password-done = 完了
share-password-saved = 共有パスワードが保存されました
share-password-removed = 共有アクセスがオフになりました
share-password-failed = 共有パスワードは変更されませんでした

## Settings and time zone

nav-settings = 設定
settings-title = 設定
settings-description = サーバー全体の設定。
settings-unavailable = 設定が利用できません
settings-time-zone = タイムゾーン
settings-time-zone-hint = 毎日、毎週、毎月のスナップショットは、夏時間の変更を含め、このゾーンの日に従っています。
settings-time-zone-saved = タイムゾーンは{ $zone }に設定されました
settings-time-zone-failed = タイムゾーンは変更されませんでした
setup-time-zone = タイムゾーン
setup-time-zone-hint = スナップショットのスケジュールは、このゾーンの日にちに従います。後から「設定」で変更できます。

## Apps

nav-apps = アプリ
apps-title = アプリ
apps-description = enzimOS サーバー用にレビューされ、一緒にインストールされたアプリ。それぞれが単独で実行され、インストール前に表示されているストレージとアクセスのみが使用されます。
apps-store = ストア
apps-installed = { $count ->
    [0]インストール済み
   *[other]インストールされました ({ $count })
}
apps-search = アプリを検索する
apps-no-match = 一致するアプリはありません
apps-catalogue-problem = カタログを更新できませんでした。最後のものを見せています
apps-need-pool = まずプールを作成します
apps-need-pool-hint = 各アプリはプール上の独自のデータセットにデータを保持するため、更新前にスナップショットを作成できます。
apps-badge-installed = インストール済み
apps-badge-ai = AI を使用します
apps-badge-gpu-required = GPU が必要です
apps-none-installed = まだアプリがありません
apps-none-installed-hint = ストアからインストールします。
apps-update-available = { $version } が利用可能
apps-status-running = 実行中
apps-status-starting = 起動
apps-status-unhealthy = 応答しない
apps-status-stopped = 停止
apps-open = 開く
apps-version-licence = バージョン { $version } · { $licence }
apps-it-may = 何ができるのか
apps-homepage = プロジェクトのウェブサイト
apps-manual-migrations = このアプリを更新するとデータベースが変更される可能性があるため、自動的にインストールされることはありません。そのデータは最初にスナップショットを作成されます。
apps-install = インストール
apps-install-title = { $name } をインストールする
apps-install-review = { $name } をインストールしますか?
apps-installed-toast = { $name } がインストールされています
apps-pool = データのプール
apps-pool-hint = アプリ独自のデータセットがここで作成され、更新するたびにスナップショットが作成されます。
apps-share-rw = アプリは、この共有内のファイルを読み取り、変更できます。
apps-share-ro = アプリはこの共有のみを読み取ることができます。
apps-share-read-only = { $name } (読み取り専用)
apps-share-missing = まず「{ $label }」の共有を作成します。
apps-restore-queued = 設定を復元した後の再インストール
apps-restore-failed = { $reason }
apps-restore-why-download = ダウンロードまたは起動できませんでした
apps-restore-why-pool = そのデータは復元されたプールにありません
apps-restore-why-policy = もうお店のルールを満たしていない
apps-restore-why-gone = もう店頭にはありません
apps-restore-why-port = その Web ポートが使用されています
apps-restore-why-gpu = このサーバーにはない GPU が必要です
apps-restore-why-other = 何か問題が発生しました
apps-restore-kept = 復元によってアプリのデータは削除されていません。
apps-restore-kept-pool = このアプリのデータを保持するプールに接続してインポートし、再試行してください。
apps-restore-section = 設定のバックアップから
apps-restore-retry-ask = もう一度やり直してください…
apps-restore-failed-title = { $name } を再度インストールできませんでした
apps-restore-failed-because = { $reason }.
apps-restore-details = 詳細
apps-restore-retry = 再試行
apps-restore-retry-title = { $name } を再度インストールしますか?
apps-restore-retry-done = { $name } が再度インストールされました
apps-badge-restoring = インストール中
apps-badge-restore-failed = インストールできませんでした
apps-gpu = GPU を使用してください
apps-gpu-hint = ビデオと写真の処理が高速化。
apps-gpu-none = このサーバーにはアプリが使用できる GPU がありません。
apps-coral = Coral TPU を使用する
apps-coral-hint = 接続された Coral USB または PCIe TPU によるハードウェア オブジェクト検出。
apps-coral-none = このサーバーには Coral TPU が接続されていません。
apps-macvlan-address = オプションの専用 LAN IP (enzimos-lan macvlan)
apps-macvlan-hint = 分離ブリッジ モードの場合は空白のままにします。予約された IPv4 アドレスを入力すると、ホスト ネットワークなしですべてのコンテナ リスナーが LAN 上で直接公開されます。
apps-manage-meta = バージョン { $version } · { $dataset } のデータ
apps-update = 更新
apps-update-to = { $version } に更新
apps-update-expands = 新しいバージョンでは次のことも許可されます。
apps-update-snapshot = そのデータは最初にスナップショットを作成されます。新しいバージョンが起動しない場合は、古いバージョンがデータとともに戻ってきます。
apps-update-title = { $name } を更新しますか?
apps-updated = { $name } が更新されました
apps-start = 開始
apps-stop = 停止
apps-restart = 再起動
apps-start-title = { $name } を開始しますか?
apps-stop-title = { $name } を止めますか?
apps-restart-title = { $name } を再起動しますか?
apps-start-done = { $name } が開始されました
apps-stop-done = { $name } が停止しました
apps-restart-done = { $name } が再起動されました
apps-categories = カテゴリー
apps-category-all = すべて
apps-category-ai = AI
apps-category-backup = バックアップ
apps-category-development = 発達
apps-category-documents = ドキュメント
apps-category-files = ファイル
apps-category-home = スマートホーム
apps-category-media = メディア
apps-category-monitoring = 監視
apps-category-music = ミュージック
apps-category-network = ネットワーク
apps-category-passwords = パスワード
apps-category-photos = 写真
apps-category-productivity = 生産性
apps-category-security = セキュリティ
apps-screenshots = スクリーンショット
apps-screenshot-n = { $name } スクリーンショット { $n }
apps-screenshot-previous = 前へ
apps-screenshot-next = 次へ
apps-settings = 設定
apps-settings-title = { $name } 設定
apps-settings-hint = 使用する共有を選択します。独自のデータは { $dataset } に残ります。
apps-settings-none = このアプリには変更する設定はありません。
apps-settings-confirm = 保存して再起動する
apps-settings-done = { $name } は新しい設定で再起動されました
step-app-configure = 設定を保存しています…
plan-step-app-configure = 新しい設定を保存します
plan-app-changes = 変更点
plan-app-share-change = { $label }: { $from } → { $to }
plan-app-gpu-on = GPU を使用してください
plan-app-gpu-off = GPU の使用をやめる
apps-logs = ログ
apps-version = バージョン { $version }
apps-licence = ライセンス: { $licence }
apps-manage = 管理
capability-net-bind-service = 標準のネットワーク ポートを使用する
capability-net-admin = ネットワーク設定を変更する
capability-net-raw = 生のネットワークトラフィックを送信する
capability-net-broadcast = ネットワーク上でブロードキャストを送信する
capability-sys-admin = システムを管理する
capability-chown = ファイルの所有者を変更する
capability-dac-override = アクセスできる任意のファイルを開きます
capability-fowner = ファイルのアクセス許可を変更する
capability-setuid = 別のユーザーに切り替える
capability-setgid = 別のグループに切り替える
capability-sys-nice = より高い優先度で実行する
capability-kill = 他のプロセスを停止する
apps-logs-title = { $name } ログ
apps-logs-empty = まだ何も記録されていません。
apps-remove = 削除
apps-remove-title = { $name } を削除しますか?
apps-removed = { $name } は削除されました
apps-keep-data = データを保管しておく
apps-keep-data-hint = { $dataset } は残るので、再インストールしても使用できます。
permission-storage-share-ro = 「{ $label }」に選択した共有を読み取ります
permission-storage-share-rw = 「{ $label }」に選択した共有を読み取り、変更します。
permission-storage-data-rw = 「{ $label }」を独自のデータセットに保持する
permission-storage-data-ro = 「{ $label }」を読んでください
permission-gpu-optional = 許可する場合は、GPU を使用してください
permission-gpu-required = GPU を使用してください
permission-coral-optional = 許可されている場合は、付属の Coral USB/PCIe TPU を使用してください
permission-coral-required = 付属の Coral USB/PCIe TPU を使用する
permission-host-network = サーバーのネットワークを直接使用してデバイスを検索します
permission-macvlan = ホスト ネットワーキングなしでローカル デバイスを検出するための enzimos-lan (macvlan) 上のオプションの専用 LAN アドレス
permission-lan-ports = ホーム ネットワーク上のデバイスによって検出される (ポート { $ports })
permission-capabilities = 次のシステム権限を使用します: { $capabilities }
permission-ai = サーバーの AI を使用します
plan-app-version = バージョン
plan-app-web = ウェブアドレス
plan-app-share-ro = 共有 { $share } を「{ $label }」と読み替えます。
plan-app-share-rw = 共有 { $share } を読み取って「{ $label }」に変更します
plan-app-data = 「{ $label }」を独自のデータセット { $dataset } に保持します
plan-app-images = { $count ->
    [one]画像
   *[other]画像 ({ $count })
}
plan-app-host-network = サーバーのネットワークを直接使用します。確認された理由: { $reason }
plan-app-expansions = 新しいバージョンでは次のことも許可されます。
plan-app-migrations = この更新により、アプリのデータベースが変更される可能性があります。そのデータは最初にスナップショットを作成されます。
plan-app-delete-data = { $dataset } 内のデータはスナップショットとともに削除されます。
plan-app-keep-data = { $dataset } 内のデータは保持されます。
plan-step-app-dataset = データセットを作成する
plan-step-app-pull = ダウンロードしてください
plan-step-app-start = 始めてください
plan-step-app-health = 起動することを確認する
plan-step-app-snapshot = データのスナップショットを取得する
plan-step-app-rollback-on-failure = 応答しない場合は、現在のバージョンとそのデータに戻ります
plan-step-app-stop = やめて
plan-step-app-keep-data = データを保管しておく
plan-step-app-delete-data = データを削除する
step-checking = チェック中…
step-app-dataset = データセットを作成中…
step-app-pull = ダウンロード中…
step-app-start = 起動…
step-app-health = 返答を待っています…
step-app-snapshot = データのスナップショットを作成しています…
step-app-rollback = 答えはなかった。戻る…
step-app-stop = 停止中…
step-app-delete-data = データを削除しています…
share-password-none-self = 未設定・共有を開くことができません
share-password-change = 変化…
share-password-change-title = 共有パスワードを変更する
share-password-change-body = 現在の共有パスワードを保存したコンピュータには、新しいパスワードが必要になります。
share-password-off-title = { $name } の共有アクセスをオフにしますか?
share-password-off-body = 現在の共有パスワードを使用しているコンピュータは、共有を開くことができなくなります。
user-sign-in-password = サインインパスワード
user-sign-in-password-hint = ダッシュボード用。このアカウントのすべてのセッションを終了します。
user-change = 変化…
apps-badge-update = 更新があります
apps-update-allow = 許可して更新する
apps-create-pool = プールを作成する
plan-app-allowed = 許可されます
expansion-storage = 新しいストレージ「{ $key }」を使用する
expansion-storage-access = 「{ $key }」でできることを変更する

## Devices and pairing
nav-devices = デバイス
devices-title = デバイス
devices-description = コンピューターは { $server } とペアリングされました。設定 › サーバー ページからコンピューターをペアリングします。
devices-unavailable = デバイスが利用できません
devices-list-title = ペアリングされたデバイス
devices-none = ペアリングされたコンピュータがありません
devices-none-hint = enzimOS コンピューターで、 [設定] › [サーバー] を開き、 [{ $server }] を選択します。
devices-backups-title = バックアップ
devices-backups-kept = バックアップは { $dataset } に保存されています
devices-backups-kept-hint = 各コンピュータのバックアップはコンピュータ上で暗号化されます。サーバーはそれらの毎日のスナップショットを 2 週間保存します。
devices-backups-none = ペアリングされたコンピューターはまだバックアップできません
devices-backups-none-hint = 暗号化されたバックアップを保持するプールを選択します。
devices-backups-no-pool = まずプールを作成します。バックアップは 1 つに保持されます。
devices-backups-set-up = プールを選択してください…
devices-backups-set-up-title = バックアップをプールに保存する
devices-backups-set-up-body = ペアリングされたコンピューターは、このプール上の新しいデータセットにバックアップされます。バックアップは各コンピュータ上で暗号化されるため、サーバーはバックアップを読み取ることができません。
devices-backups-pool = プール
devices-backups-set-up-confirm = バックアップを設定しますか？
devices-backups-ready = ペアリングされたコンピュータがバックアップできるようになりました
device-feature-backups = バックアップ
device-feature-ai = AI
device-feature-files = ファイル
device-feature-notifications = 通知
device-seen = 最終確認: { $when }
device-paired = ペアリング済み: { $when }
device-backups = 使用済み: { $used }
device-backups-of = バックアップでは { $used } または { $quota } を使用します
device-ai-today = { $count ->
    [one]今日は AI 件のリクエストがありました
   *[other]今日の{ $count } AI 件のリクエスト
}
device-cleanup = クリーンアップを許可する
device-cleanup-until = { $time } まで古いバックアップは削除される可能性があります
device-cleanup-stop = クリーンアップを停止する
device-cleanup-allowed = { $name } は古いバックアップを 1 時間削除する可能性があります
device-cleanup-failed = クリーンアップは許可されていませんでした
device-quota = バックアップスペース…
device-quota-title = { $name } のバックアップ スペース
device-quota-label = GB のほとんどのスペース
device-quota-hint = プールの空き領域以外に制限を設けない場合は、空のままにします。
device-quota-invalid = 整数ギガバイトを入力してください
device-quota-save = 保存
device-quota-failed = バックアップ領域は変更されませんでした
device-remove = 取り除く…
device-remove-title = { $name } を削除しますか?
device-remove-body = { $server } には到達できなくなりました。サーバーを再度使用するには、再度ペアリングします。
device-remove-backups = そのバックアップはサーバー上に残り、{ $account } の別のコンピューターがバックアップから復元できます。
device-remove-files = { $account } の共有パスワードが変更され、{ $account } の他のペアリングされたコンピュータは新しいパスワードを受け取ります。
device-remove-confirm = 削除
device-removed = { $name } が削除されました
device-remove-failed = コンピューターは削除されませんでした
pairing-code-title = ペアリング { $device }
pairing-code-body = { $account } は { $device } とペアリングしています。このコードを { $device } に入力します。
pairing-code-label = ペアリングコード
pairing-code-expires = { $time } に期限切れになります
pairing-code-hint = これを開始していない場合は、コードを共有せず、ペアリングをキャンセルしてください。コードは 1 回の試行のみで機能します。
pairing-code-hint-console = これを開始していない場合は、コードを共有しないでください。コードは 1 回の試行のみで機能します。
pairing-code-cancel = ペアリングをキャンセルする
pairing-cancel-failed = ペアリングは解除されていませんでした

## Settings: apps and AI
settings-apps-title = アプリ
settings-plain-ports = ホームネットワーク上のプレーンな Web アドレス
settings-plain-ports-hint = アプリは http://{ $server }.local と独自のポートでも応答します。安全なアドレスのみを使用するには、これをオフにしてください。
settings-plain-ports-open-title = アプリの通常の Web アドレスを開きますか?
settings-plain-ports-close-title = アプリの通常の Web アドレスを閉じますか?
settings-plain-ports-open = アプリを開いて再起動する
settings-plain-ports-close = アプリを閉じて再起動する
settings-plain-ports-opened = アプリの通常の Web アドレスはオープンです
settings-plain-ports-closed = アプリは安全なアドレスでのみ応答します
settings-ai-title = AI
settings-ai-ready = ペアリングされたコンピューターとアプリはサーバーの AI を使用できます
settings-ai-running = 実行中
settings-ai-stopped = 稼働していない
settings-ai-models = モデル: { $models }
settings-ai-no-models = サーバーの AI にはモデルがありません
settings-ai-no-models-hint = サーバー上にモデルを追加して、ペアリングされたコンピューターやアプリからモデルを使用します。
settings-ai-off = サーバーの AI が実行されていません
settings-ai-off-hint = ペアリングされたコンピューターは、独自の AI を使用し続けます。 AI サービスをサーバーにインストールして、より大きなモデルを共有します。
boot-title = ブートとディスクのセキュリティ
boot-description = このサーバーがどのように起動し、システム ディスクを保護するか。
boot-on = オン
boot-off = オフ
boot-unavailable = 利用不可
boot-secure = セキュアブート
boot-secure-on = ファームウェアは署名付きブート ソフトウェアのみを起動し、システムはこのサーバー独自のキーを保持する必要があります。
boot-secure-off = ファームウェアでオフになっているため、サーバーは署名されていないソフトウェアも起動します。
boot-secure-unavailable = このサーバーのファームウェアには Secure Boot がないか、レガシー (BIOS) モードで起動されました。
boot-lockdown = カーネルのロックダウン
boot-lockdown-on = 管理者であっても、未署名のカーネル モジュールや、実行中のカーネルを変更するその他の方法をブロックします。
boot-lockdown-off = オフ: このサーバーは、ロックダウンが enzimOS サーバーの一部になる前にインストールされていたか、別のシステムが起動されました。
boot-disk = システムディスクの暗号化
boot-encrypted = 暗号化された
boot-not-encrypted = 暗号化されていません
boot-disk-encrypted = システムとこのサーバーのキーは暗号化されています。他のディスク上のストレージ プールは、これによって暗号化されません。
boot-disk-plain = サーバーを再インストールして、システム ディスクを暗号化します。他のディスク上のストレージ プールは保持されます。
boot-unlock = 起動時にロックを解除する
boot-unlock-automatic = 自動
boot-unlock-setting-up = セットアップ中
boot-unlock-recovery = リカバリーキー
boot-unlock-sealed = TPM は、更新後など、サーバーが独自の署名付きシステムを起動するときにディスクのロックを解除します。ブート セットアップが変更されると、サーバーは回復キーを要求します。
boot-unlock-first-start = 自動的にロックが解除されます。次回起動時にセットアップが終了します。
boot-unlock-custom = TPM は、ダッシュボードの外部で行われたセットアップでディスクのロックを解除します。
boot-unlock-none = 起動するたびにサーバーの画面に回復キーを入力するか、以下で自動ロック解除を設定します。
boot-unlock-no-tpm = このサーバーには TPM がありません。起動するたびにサーバーの画面に回復キーを入力してください。
boot-rebind = 自動ロック解除を再度設定する
boot-rebind-hint = サーバーが起動時に回復キーを要求した後、たとえば Secure Boot またはファームウェアのアップデートをオンにした後。
boot-rebind-button = 設定…
boot-rebind-title = 再度自動的にロックを解除しますか?
boot-rebind-body = TPM は、サーバーが今回の方法で起動するたびにディスクのロックを解除します。インストール時に書き留めた回復キーを入力します。保存されていません。
boot-recovery-key = リカバリーキー
boot-rebind-confirm = 設定
boot-rebind-done = ディスクのロックが再び自動的に解除されます
boot-enable-title = Secure Boot をオンにする
boot-enable-note = Secure Boot をオンにすると、サーバーの起動方法が変更されるため、起動時に回復キーが要求されます。キーをご用意の上、ここで再度自動ロック解除の設定を行ってください。
boot-enable-firmware = 画面とキーボードを接続し、サーバーを再起動して、ファームウェア設定で Secure Boot をオンにします。その後起動しない場合は、そこでサードパーティ (Microsoft UEFI CA) 証明書も許可します。
boot-enable-mok = 次回起動時に、青色の MOK マネージャーが表示されたらキーを押します。 「ディスクからキーを登録」を選択し、ブート パーティションを選択して、ENROLL_THIS_KEY.cer を選択します。
boot-enable-fingerprint = 指紋が次のとおりであることを確認します。
boot-enable-reboot = 確認して、[再起動]を選択します。

## System updates
updates-title = アップデート
updates-unavailable = アップデートは利用できません
updates-description = このサーバーが実行するリリースと更新時期。
updates-release = { $sequence } · { $released } をリリース
updates-release-unknown = 発売は不明
updates-checking = アップデートをチェック中…
updates-never-checked = まだチェックされていません。
updates-check-error = 最後のチェックが失敗しました: { $error }
updates-available = リリース { $sequence } が利用可能です。
updates-up-to-date = 最新の。 { $when }を確認しました。
updates-check = 今すぐチェック
updates-checking-short = チェック中…
updates-check-failed = アップデートを確認できませんでした
updates-install = アップデート…
updates-install-title = リリース { $sequence } をインストールする
updates-install-confirm = アップデートして再起動する
updates-installed = アップデートがインストールされます。サーバーが再起動します。
updates-restore-point = 復元ポイント
updates-restore-point-hint = システムはリリース { $sequence } と同様に、{ $when } を保存しました。あなたのデータはその一部ではありません。
updates-restore-point-hint-unknown = 前回の更新前のシステムでは、{ $when } が保存されました。あなたのデータはその一部ではありません。
updates-no-restore-point = 復元ポイントはまだありません
updates-no-restore-point-hint = 更新するたびにシステムが元の状態で保存されるため、元に戻すことができます。最後の 1 つだけが保持されます。
updates-roll-back = ロールバック…
updates-roll-back-title = 復元ポイントに戻る
updates-roll-back-confirm = ロールバックして再起動する
updates-rolling-back = サーバーが再起動し、復元ポイントに戻ります。
updates-automatic = 自動更新
updates-automatic-hint-on = 毎日この時間に新しいリリースをインストールし、その後再起動します。アプリが数分間停止します。
updates-automatic-hint-off = オフ。アップデートは、選択した場合にのみインストールされます。
updates-automatic-time = 時刻
updates-schedule-failed = 自動更新を変更できませんでした
updates-custom = カスタム
updates-custom-source = 更新は別のソースからのものです
updates-custom-source-hint = { $url }、キー { $key } によって署名されています。
updates-default-source = デフォルトのソースを使用する
updates-default-source-title = enzim.dev から再度更新を取得します
updates-default-source-done = 更新は再び enzim.dev から行われます。
updates-unsupported = このサーバーはそれ自体を更新できません
updates-unsupported-hint = アップデートが存在する前にインストールされました。アップデートを入手するには、再インストールしてください。他のディスク上のプールは保持され、再度インポートできます。設定、アカウント、ペアリングされたコンピューターが再セットアップされます。
updates-reinstall-needed = 再インストールが必要です
plan-update-released = リリースされました
plan-update-restore-point = 現在のシステムが復元ポイントとして保持されます。更新されたシステムが起動しない場合、サーバーは自動的にシステムに戻ります。
plan-update-restore-point-replaced = 現在のシステムは、現在の復元ポイントを置き換えます。更新されたシステムが起動しない場合、サーバーは自動的にシステムに戻ります。
plan-update-restart = アップデートがインストールされるとサーバーが再起動します。
plan-update-restart-apps = アップデートがインストールされるとサーバーが再起動します。 { $apps } 停止し、その後再び開始します。
plan-update-packages = { $count ->
    [one]1 パッケージの変更
   *[other]{ $count } パッケージの変更
}
plan-update-new = 新しい、{ $version }
plan-rollback-target = に戻ります
plan-rollback-to-unknown = 前回のアップデート前のシステム
plan-rollback-keeps = プール、共有、スナップショット、アプリのデータは変更されません。
plan-rollback-undoes = アップデート以降に行われた設定、アカウント、ペアリングされたコンピュータへの変更は元に戻されます。
plan-rollback-restart = サーバーが再起動して終了します。
plan-rollback-restart-apps = サーバーが再起動して終了します。 { $apps } 停止し、その後再び開始します。
step-update-verify = アップデートが本物であることを確認しています…
step-update-download = アップデートをダウンロード中…
step-apps-stop = アプリを停止しています…
step-restore-point = 復元ポイントを保存しています…
step-update-install = アップデートをインストールしています…
step-boot-update = 新しいシステムの開始を準備しています…
step-restart = 再起動中…

## Linked servers
nav-servers = サーバー
nav-network = ネットワーク
servers-title = サーバー
servers-description = このサーバーとそれにリンクされている enzimOS サーバー。リンクには両方のサーバーの管理者が必要です。
servers-link = サーバーをリンクする
servers-unavailable = サーバーが利用できない
servers-this = このサーバー
servers-linked-by = { $host } · { $account } { $when } によってリンクされました
servers-none = 他のサーバーはリンクされていません
servers-none-hint = 別の enzimOS サーバーをリンクすると、こことそのサーバーのサーバー ページの両方が表示されます。
servers-open = 開く
servers-unlink = リンクを解除…
servers-unlink-title = { $name } のリンクを解除しますか?
servers-unlink-body = { $name } と { $server } は相互に表示されなくなります。どちらのサーバーでも何も削除されず、再度リンクできます。
servers-unlink-confirm = リンクを解除する
servers-unlinked = { $name } リンクが解除されました
servers-unlink-failed = サーバーのリンクを解除できませんでした
servers-linked = { $name } がリンクされました
servers-state-good = 良い
servers-state-attention = 注意が必要です
servers-state-unreachable = 答えない
servers-state-unlinked = そこでリンクが解除されました
servers-unreachable-hint = 答えは出なかった。ネットワークがオフになっているか、別のネットワーク上にある可能性があります。
servers-unreachable-since = 最後に回答したのは{ $when }です。ネットワークがオフになっているか、別のネットワーク上にある可能性があります。
servers-unlinked-hint = このサーバーはもう受け入れられません。ここでリンクを解除し、必要に応じて再度リンクします。
servers-apps = アプリ
servers-apps-running = { $running }/{ $installed } が実行中
servers-computers = コンピュータ
servers-computers-count = { $count ->
    [one]1ペア
   *[other]{ $count } ペアリングされました
}
servers-processor = プロセッサー
servers-memory = メモリ
servers-of = { $used }/{ $total }
servers-pool-used = { $name } で使用されるスペース
servers-no-pools = まだプールはありません。
servers-version-uptime = バージョン { $version } · { $uptime } で実行中
servers-link-title = サーバーをリンクする
servers-link-body = 他のサーバーの管理者アカウントでサインインします。次に、そのサーバーのダッシュボードと画面に 6 桁のコードが表示されるので、それをここに入力します。
servers-link-looking = このネットワーク上でサーバーを探しています…
servers-link-nearby = このネットワーク上のサーバー
servers-link-address = サーバ
servers-link-address-hint = nas.local などの名前、またはアドレス。
servers-link-account = そのサーバーの管理者
servers-link-account-hint = このサーバーではなく、別のサーバー上のアカウント。
servers-link-totp = このアカウントには 2 番目の要素が必要です。
servers-link-totp-label = 認証アプリのコード
servers-link-continue = 続行
servers-link-code-title = { $server } のコードを入力してください
servers-link-code-body = { $server } は、ダッシュボードと独自の画面に 6 桁のコードを表示するようになりました。ここに入力してください。
servers-link-code = コード
servers-link-confirm = リンク
servers-link-unreachable = 他のサーバーは応答しませんでした。その名前を確認し、それがこのネットワーク上に存在することを確認してください。
pairing-link-title = { $device } がリンクを希望しています
pairing-link-body = { $account } はサーバー { $device } をこのサーバーにリンクしています。このコードを { $device } に入力します。
pairing-link-hint = これを開始していない場合は、コードを共有せず、リンクをキャンセルしてください。コードは 1 回の試行のみで機能します。
pairing-link-hint-console = これを開始していない場合は、コードを共有しないでください。コードは 1 回の試行のみで機能します。
pairing-link-cancel = リンクしないでください

## Changing a pool's layout

vdev-mirror = { $count } ディスクのミラー
vdev-raidz1 = { $count } ディスクの RAIDZ1
vdev-raidz2 = { $count } ディスクの RAIDZ2
vdev-raidz3 = { $count } ディスクの RAIDZ3
vdev-disk = ディスク1枚
vdev-role-data = データ · { $kind }
vdev-role-special = 特殊 (メタデータと小さなファイル) · { $kind }
vdev-role-cache = 読み取りキャッシュ · { $kind }
vdev-role-log = ログの書き込み · { $kind }
vdev-role-spare = スペア · { $kind }
vdev-role-dedup = 重複排除テーブル · { $kind }
pool-activity = バックグラウンドでの作業
pool-cache-remove = 削除
pool-change = プールを変更します…
pool-change-title = { $name } を変更します
pool-change-advanced = 詳細
pool-datasets = データセット
pool-change-special-disks = 2 つまたは 3 つの SSD を選択してください
pool-change-cache-disks = SSD を選択してください
pool-change-no-ssds = 空のSSDはありません。メタデータ用の読み取りキャッシュと高速 SSD は SSD でのみ役立つため、ハードディスクは提供されません。
pool-change-disks = { $count ->
    [one]ディスクを選択してください
   *[other]{ $count } 個以上のディスクを選択してください
}
pool-change-no-disks = 空のディスクはありません。サーバーにディスクを追加するか、「ディスク」の下にある古いデータを含むディスクを消去します。
pool-change-cache = SSD 読み取りキャッシュを追加する
pool-change-cache-why = よく読まれるファイルのコピーを高速ディスクに保存します。安全: ディスクに障害が発生しても何も失われないため、1 つのディスクで十分です。
pool-change-cache-title = 読み取りキャッシュを { $name } に追加します
pool-change-cache-hint = NVMe SSD などの高速ディスクを選択します。頻繁に開くファイルの読み取りが高速化されます。書き込みは速くありません。
pool-change-cache-confirm = 消去してキャッシュとして追加
pool-change-cache-done = 読み取りキャッシュが { $name } に追加されました
pool-change-space = ディスクを追加してスペースを増やす
pool-change-space-why = プールの残りの部分と同じ保護を持つディスクのグループを追加します。
pool-change-space-title = { $name } にディスクを追加します
pool-change-space-hint = { $count ->
    [one]ディスクを 1 枚追加します。プールは新しいファイルをすべてのディスクに分散します。
   *[other]プールの他のディスクと同じ方法で、{ $count } 個以上のディスクを追加します。同じサイズのディスクはスペースを無駄にしません。
}
pool-change-space-single-warning = このプールにはコピーがありません。ディスクを追加するとスペースが追加されますが、どちらかのディスクを失うとプール全体が失われます。代わりにミラー ディスクを追加してコピーを保持します。
pool-change-space-confirm = 消して追加する
pool-change-space-done = ディスクが { $name } に追加されました
pool-change-attach-raidz = RAIDZ にディスクを 1 つ追加します
pool-change-attach-raidz-why = RAIDZ 拡張: プールはオンラインのままで、約 1 ディスク分のスペースずつ増加します。以前に書き込まれたファイルは、再書き込みされるまで古いパリティ レイアウトを保持します。
pool-change-attach-mirror = ミラーディスクを追加する
pool-change-attach-mirror-why = すべての完全なコピーを別のディスクに保存するため、ディスクが失われてもプールは存続します。
pool-change-attach-title = { $name } にディスクを追加します
pool-change-attach-hint = 少なくともプールのディスクと同じ大きさのディスクを選択してください。コピーはバックグラウンドで実行されます。プールは引き続き使用できます。
pool-change-attach-confirm = 消して追加する
pool-change-attach-done = { $name } は新しいディスクを取り込んでいます
pool-change-upgrade = ディスクをより大きなディスクに交換する
pool-change-upgrade-why = プールの保護を維持しながら、一度に 1 つずつディスクを交換します。グループ内のすべてのディスクが大きくなると、プールは自動的に大きくなります。
pool-change-upgrade-title = { $name } のディスクをより大きなディスクと交換します
pool-change-upgrade-hint = 古いディスクは、新しいディスクが完全なコピーを保持するまで使用され続け、その後、古いデータが消去されるまでプールに残ります。他も同様に交換します。
pool-change-upgrade-old = 取り出すディスク
pool-change-upgrade-new = 入れるディスクが大きくなる
pool-change-upgrade-confirm = 新しいディスクを消去して交換します
pool-change-upgrade-done = { $name } はより大きなディスクを使用するようになりました
pool-change-special = フォルダーのリストや小さなファイル用に高速 SSD を追加します
pool-change-special-why = プールのメタデータと最大 64 KB のファイルを高速 SSD に配置します。ミラーリングのみ: ミラーリングが失われると、プール全体が失われます。
pool-change-special-title = { $name } に高速 SSD を追加する
pool-change-special-hint = 2 つまたは 3 つの SSD を選択します。それらは鏡になります。フォルダーのリストと小さなファイルの表示が高速になります。
pool-change-special-warning = 特別な vdev は永久にプールの一部になります。すべてのディスクに障害が発生すると、{ $name } 内のすべてのファイルが、他のディスク上にあるものも含めて失われます。 USB ディスクではなく、良質の SSD を使用してください。
pool-change-special-confirm = SSDを消去して追加する
pool-change-special-done = 高速 SSD が { $name } に追加されました
pool-change-remove-cache-title = { $name } から読み取りキャッシュを削除しますか?
pool-change-remove-cache-hint = 何も失われません。キャッシュにはコピーのみが保持されます。ディスクには、消去するまで古いデータが保持されます。
pool-change-remove-cache-confirm = 削除
pool-change-remove-cache-done = { $name } から読み取りキャッシュが削除されました
pool-change-delete = このプールを削除します
pool-change-delete-why = プールとその共有を削除し、そのディスクを解放します。ディスクには、消去するまで読み取り可能なデータが保持されている可能性があります。
pool-change-delete-title = { $name } を削除しますか?
pool-change-delete-hint = レビューには、{ $name } に依存するものがリストされています。その共有とそれを使用するアプリが最初に削除されます。
pool-change-delete-warning = { $name } 内のすべてのファイル、スナップショット、バックアップは完全に削除されます。まず必要なものをコピーします。
pool-change-delete-type = { $name } と入力して確認します
pool-change-delete-confirm = プールの削除
pool-change-delete-done = { $name } が削除されました。ディスクには、消去するまで読み取り可能なデータが保持されている可能性があります
step-pool-add = ディスクを追加しています…
step-pool-expand = 拡張を開始しています…
step-pool-mirror = ディスクを接続しています…
step-pool-remove-device = ディスクを取り外しています…
step-pool-stop-apps = アプリを停止して削除しています…
step-pool-remove-shares = 株式を削除しています…
step-pool-destroy = プールを削除しています…
step-disk-erase = ディスクを消去中…
plan-step-checking-disks = ディスクが選択したものであることを確認してください
plan-step-pool-add = ディスクをプールに追加します
plan-step-pool-expand = RAIDZ をディスク 1 つ分拡張します。バックグラウンドで終了します
plan-step-pool-mirror = ディスクを接続します。コピーはバックグラウンドで終了します
plan-step-pool-remove-device = キャッシュディスクをプールから取り出します
plan-step-pool-stop-apps = それを使用しているアプリを停止して削除します
plan-step-pool-remove-shares = 共有を削除する
plan-step-pool-destroy = プールを削除する
plan-step-disk-erase = ディスク全体を消去する
plan-added = 追加します
plan-cache-safe = キャッシュにはコピーのみが保持されます。キャッシュを失ってもデータが失われることはありません。
plan-special-risk = この特別な vdev を失うと、プール全体が失われます。これはミラーであるため、ディスクの 1 つに障害が発生しても安全です。
plan-no-redundancy = プールにはコピーが保持されません。ディスクのいずれかを失うと、すべてが失われます。
plan-expands = 拡張前に書き込まれたファイルは、再書き込みされるまで古いパリティ レイアウトを保持します。
plan-destroys = プール内のすべてが削除されます。
plan-removes-shares = 削除された共有: { $shares }
plan-removes-apps = 削除されたアプリ (このプール内のデータは削除されます): { $apps }
plan-removes-backups = ここに保存されているデバイスのバックアップは削除されます: { $dataset }
plan-removes-datasets = 削除されたデータセット: { $datasets }
plan-removes-snapshots = { $count ->
    [one]1 つのスナップショットが削除されました
   *[other]{ $count } スナップショットが削除されました
}
plan-upgrade = 古いディスクは、新しいディスクが完全なコピーを保持するまでプール内に残ります。
plan-removed-disks = プールから出ます

## Files

files-title = ファイル
files-description = 共有内のファイルは、ネットワーク経由でコンピュータに表示されるため、開くことができます。
files-share = 共有
files-location = 場所
files-upload = アップロード
files-new-folder = 新しいフォルダー
files-no-shares = まだオープンする株がありません
files-no-shares-hint = 管理者は、[共有] ページへのアクセスを許可します。
files-read-only = { $share } から表示およびダウンロードできますが、変更することはできません。
files-empty = このフォルダーは空です。
files-empty-writable = このフォルダーは空です。ここにファイルをドロップするか、アップロードを使用します。
files-drop-hint = ファイルをこのフォルダーにアップロードするには、ここにファイルをドロップします。
files-name = 名前
files-size = サイズ
files-modified = 修正済み
files-select-all = すべてを選択
files-select = { $name }を選択してください
files-selected = { $count ->
    [one]1 件が選択されました
   *[other]{ $count } が選択されました
}
files-download = ダウンロード
files-rename = 名前を変更
files-move = 動く
files-delete = 削除
files-restore = 復元
files-snapshots = 以前のバージョン
files-other-snapshot = また今度
files-snapshots-title = { $share } の以前のバージョン
files-snapshots-hint = スナップショットでは共有がそのまま維持されます。そのうちの 1 つを開いて全体を調べ、そこからファイルを復元します。
files-snapshots-none = まだスナップショットはありません。 [スナップショット] ページで、この共有のデータセットに対してそれらをオンにします。
files-in-snapshot = この共有は { $when } にあったものとして表示されています。これは読み取り専用です。ファイルを選択して復元します。
files-back-to-now = 今に戻る
files-snapshot-manual = 手で撮影: { $name }
files-uploads = アップロード中
files-move-to = に移動します
files-move-no-folders = ここにはフォルダーはありません。
files-mkdir-title = 新しいフォルダー
files-mkdir-confirm = 作成
files-mkdir-done = フォルダーを作成しました
files-rename-title = 「{ $name }」の名前を変更します
files-rename-confirm = 名前を変更
files-rename-done = 名前変更
files-move-title = { $count ->
    [one]「{ $name }」を移動
   *[other]{ $count } アイテムを移動
}
files-move-confirm = ここに移動
files-move-done = { $count ->
    [one]移転しました
   *[other]{ $count } アイテムが移動されました
}
files-delete-title = { $count ->
    [one]「{ $name }」を削除しますか?
   *[other]{ $count } アイテムを削除しますか?
}
files-delete-body = 削除されたファイルは永久に失われます。
files-delete-body-snapshots = スナップショットが保存されている間は、以前のバージョンからそれらを取り戻すことができます。
files-delete-confirm = 削除
files-delete-done = { $count ->
    [one]削除されました
   *[other]{ $count } 個のアイテムが削除されました
}
files-restore-title = { $count ->
    [one]「{ $name }」を復元しますか?
   *[other]{ $count } アイテムを復元しますか?
}
files-restore-body = これらは { $when } にあった状態でコピーされて戻されます。同じ名前のファイルは保持されるようになりました。復元されたコピーには番号が付けられます。
files-restore-confirm = 復元
files-restored = { $count ->
    [one]復元されました
   *[other]{ $count } アイテムが復元されました
}

## Maintenance

settings-maintenance = メンテナンス
settings-logs = ログ
settings-logs-hint = サーバーが記録したもの、最新のものは最後に表示されます。何かがうまくいかないときに役立ちます。
settings-logs-source = どのログ
settings-logs-show = 表示
settings-logs-refresh = 更新
settings-logs-empty = 何も記録されませんでした。
settings-logs-problems = 警告とエラー
settings-logs-server = enzimOS サーバー
settings-logs-storage = プールとディスク
settings-logs-shares = 株式
settings-logs-network = ネットワークとVPN
settings-logs-apps = アプリ
settings-logs-vms = 仮想マシン
settings-logs-updates = アップデート
settings-restart = 再起動
settings-restart-hint = アプリと共有は正常に停止し、自動的に再開されます。
settings-restart-button = 再起動
settings-restart-title = { $server } を再起動しますか?
settings-restart-done = 再起動中。ダッシュボードは 1 ～ 2 分で戻ります
settings-shutdown = シャットダウン
settings-shutdown-hint = サーバーの電源をオフにします。電源ボタンで再度起動します。
settings-shutdown-button = シャットダウン
settings-shutdown-title = { $server } をシャットダウンしますか?
settings-shutdown-done = シャットダウン中
step-power-restart = 再起動中…
step-power-shutdown = シャットダウン中…
plan-step-power-restart = 数秒後に再起動します
plan-step-power-shutdown = 数秒後にシャットダウンします
plan-power-restart = サーバーが復旧するまで (通常は 1 ～ 2 分以内)、共有とアプリは利用できません。
plan-power-shutdown = 誰かが電源ボタンを押してサーバーを再度オンにするまで、共有、アプリ、およびバックアップは停止します。
plan-power-apps-restart = これらのアプリは停止し、再び起動します: { $apps }
plan-power-apps-shutdown = 次のアプリが停止します: { $apps }

## Notification agents

alerts-title = 通知
alerts-description = このダッシュボードとペアリングされたコンピューター以外に、サーバーが障害のあるディスク、プール、アップデート、アプリについて通知する場所。
alerts-add = 通知サービスを追加する
alerts-unavailable = 通知サービスを読み込めません
alerts-none = このダッシュボードとペアリングされたコンピューターのみが通知されます
alerts-none-hint = 電子メール、ntfy や Pushover などの電話アプリ、またはチャットを追加して、自宅から離れた場所にいても問題について聞くことができます。
alerts-test = テスト
alerts-test-sent = { $name } を通じてテストが送信されました
alerts-test-failed = { $name } はテストを送信できませんでした
alerts-saved = { $name } を保存しました
alerts-removed = { $name } が削除されました
alerts-remove = 削除
alerts-save = 保存
alerts-save-test = テストを保存して送信する
alerts-failing = 失敗しました
alerts-off = オフ
alerts-last-failed = 前回の送信失敗: { $error }
alerts-kind = サービス
alerts-name = 名前
alerts-optional = (オプション)
alerts-secret-kept = 保存されました。空のままにしておきます
alerts-min-level = レベル
alerts-level-info = すべて
alerts-level-success = すべて
alerts-level-warning = 警告とエラー
alerts-level-error = エラーのみ
alerts-events = 私に送ってください
alerts-enabled = 通知を送信する
alerts-summary = 毎日のまとめ
alerts-summary-hint = プール、ディスク、アプリ、およびその日の警告を 1 日 1 回、[毎日の概要] にチェックが入っているサービスに送信します。
alerts-summary-never = 一度もない
alerts-summary-saved = { $hour } での毎日の概要
alerts-summary-off-saved = 毎日の要約はありません
alerts-kind-smtp = 電子メール
alerts-kind-ntfy = ntfy
alerts-kind-gotify = ゴティファイ
alerts-kind-pushover = プッシュオーバー
alerts-kind-discord = 不和
alerts-kind-telegram = 電報
alerts-kind-slack = スラック
alerts-kind-webhook = Webhook
alerts-kind-smtp-hint = メールプロバイダーの SMTP サーバー経由で電子メールを送信します。ほとんどの場合、通常のパスワードではなくアプリのパスワードが必要です。
alerts-kind-ntfy-hint = 携帯電話の ntfy アプリにプッシュします。誰も推測しないトピック名を選択するか、トークンを使用して独自の ntfy サーバーを使用します。
alerts-kind-gotify-hint = 独自の Gotify サーバーにプッシュします。そこにアプリケーションを作成し、そのトークンを貼り付けます。
alerts-kind-pushover-hint = Pushover アプリにプッシュします。あなたのユーザーキーはpushover.netにあります。そこにトークン用のアプリケーションを作成します。
alerts-kind-discord-hint = Discord チャンネルに投稿します。チャネルの設定で、Webhook を作成し、そのアドレスを貼り付けます。
alerts-kind-telegram-hint = Telegram ボットから送信します。 @BotFather で作成し、メッセージを送信して、そのトークンとチャット ID を貼り付けます。
alerts-kind-slack-hint = 受信 Webhook を通じて Slack チャネルに投稿します。
alerts-kind-webhook-hint = JSON (サーバー、イベント、レベル、タイトル、本文、時間) を任意のアドレスに投稿します。シークレットを使用すると、各リクエストには X-Enzimos-Signature HMAC-SHA256 ヘッダーが含まれます。
alerts-field-host = SMTPサーバー
alerts-field-port = ポート
alerts-field-security = 暗号化
alerts-field-user = ユーザー名
alerts-field-password = パスワード
alerts-field-from = から
alerts-field-to = To (複数の場合はカンマで区切ります)
alerts-field-server = サーバ
alerts-field-topic = トピック
alerts-field-token = トークン
alerts-field-chat = チャット ID
alerts-field-url = 住所
alerts-field-secret = 署名の秘密
alerts-security-starttls = STARTTLS (ポート 587)
alerts-security-tls = TLS (ポート 465)
alerts-security-none = なし (ローカルリレーのみ)
alerts-event-disks = ディスクの健全性
alerts-event-temperature = ディスク温度
alerts-event-smart = SMART テスト
alerts-event-burn-in = ディスクのバーンイン
alerts-event-pools = プールの健全性
alerts-event-checks = スクラブとパリティチェック
alerts-event-power = UPSと電源
alerts-event-network = ネットワークとVPN
alerts-event-apps = アプリ
alerts-event-automation = オートメーション
alerts-event-replication = レプリケーション
alerts-event-vms = 仮想マシン
alerts-event-updates = アップデート
alerts-event-backups = バックアップ
alerts-event-devices = ペアリングされたコンピュータ
alerts-event-system = その他
alerts-event-summary = 毎日のまとめ

## Logs, diagnostics, disk checks and burn-in

settings-logs-since = から
settings-logs-since-hour = 最後の1時間
settings-logs-since-day = 最終日
settings-logs-since-boot = サーバーが立ち上がってから
settings-logs-since-week = 先週
settings-logs-since-all = すべてが保管されています
settings-logs-search = 検索
settings-logs-search-hint = 探すべき言葉
settings-logs-save = ファイルとして保存
settings-diagnostics = 診断
settings-diagnostics-hint = サポートしてくれる人と共有できる 1 つのファイル: ログ、ストレージ、ディスク レポート、バージョン。名前、アカウント、シリアル番号、アドレスが削除されます。
settings-diagnostics-download = ダウンロード
disk-checks-title = ディスクチェック
disk-checks-description = ディスクは動作を継続しながら自身をテストし、温度が上がりすぎるとサーバーが警告します。
disk-checks-unavailable = ディスクチェックをロードできません
disk-checks-short = 簡単なセルフテスト
disk-checks-short-hint = ディスクあたり約 2 分。ディスクの電子機器とその表面のサンプルをチェックします。
disk-checks-long = 完全なセルフテスト
disk-checks-long-hint = ディスク全体を読み取ります。大きなディスクでは数時間。バックグラウンドで実行されるため、ディスクの速度が少し遅くなります。
disk-checks-temperatures = ディスクが (°C) に達したときに警告する
disk-checks-hdd-warning = ハードディスク: 暖かい
disk-checks-hdd-critical = ハードディスク: 熱すぎる
disk-checks-ssd-warning = SSD: 暖かい
disk-checks-ssd-critical = SSD: 暑すぎます
disk-checks-save = 保存
disk-checks-saved = ディスクチェックが保存されました
disk-checks-not-saved = ディスクチェックが保存されませんでした
disk-smart-none = このディスクは SMART データを報告しません
disk-smart-none-hint = USB エンクロージャと仮想ディスクは、多くの場合、これを隠します。その健康状態は監視できません。
disk-temperature = 温度
disk-hours = 電源が入っています
disk-hours-value = { $hours }時間
disk-years = { $years }年
disk-health = 健康
disk-test-short = 簡単なテストを実行する
disk-test-long = 完全なテストを実行する
disk-test-unsupported = このディスクではセルフテストを実行できません。
disk-test-running = セルフテストが実行中です: { $remaining }% 残っています
disk-test-started-short = クイックセルフテストが開始されました
disk-test-started-long = 完全なセルフテストが開始されました
disk-test-minutes = ディスクでは { $minutes } 分かかると予想されます。
disk-tests = セルフテスト
disk-tests-none = セルフテストはまだ記録されていません。
disk-test-kind = テスト
disk-test-result = 結果
disk-test-at = いつ
disk-test-hours = { $hours }時
disk-attributes = { $count ->
    [one]1 SMART 属性
   *[other]{ $count } SMART 属性
}
disk-attribute = 属性
disk-attribute-value = 価値
disk-attribute-worst = 最悪
disk-attribute-threshold = しきい値
disk-attribute-raw = 生
burn-in = 焼き付き
burn-in-why = データを信頼する前にこのディスクをテストしてください
burn-in-why-hint = 新品または中古のディスクで障害が発生するのは、ほとんどの場合、最初の数週間です。バーンインでそれがわかりました。
burn-in-start = 燃え尽きる…
burn-in-again = また燃え上がる…
burn-in-title = バーンイン{ $model }
burn-in-explain = サーバーはディスク全体の書き込みと読み取りを行った後、ディスクで完全な自己テストを実行します。摩耗を示すカウンターを前後で比較します。その間、サーバーを使用できます。このディスクは、終了するまでプールに参加できません。
burn-in-mode = テスト
burn-in-mode-write = 書き込みとチェック（ディスクを消去）
burn-in-mode-read = 読み取り専用 (内容は保持されます)
burn-in-mode-write-hint = ディスク全体で 4 つのパターン: ここで約 { $hours } 時間、それにセルフテスト。新しいディスクの徹底的なテスト。
burn-in-mode-read-hint = すべてのブロックを 1 回読み取ります: 約 { $hours } 時間とセルフテスト。読み取り不可能な領域は検出しますが、弱い領域は検出しません。
burn-in-confirm-write = 消去して焼き付ける
burn-in-confirm-read = 開始
burn-in-started-toast = 焼き付きが始まりました。それが終わったら言われるでしょう
burn-in-phase-badblocks = すべてのブロックをテストする
burn-in-phase-smart = ディスクの完全なセルフテストを待っています
burn-in-phase-done = 完了中
burn-in-started = { $when } · { $mode } を開始しました
burn-in-stop = 停止
burn-in-stop-title = 焼き付きを止めますか？
burn-in-stopped-toast = 焼き付きが停止しました
burn-in-result-passed = バーンインに合格しました
burn-in-result-failed = バーンインに失敗しました
burn-in-result-stopped = 焼き付きは終了前に停止しました
burn-in-badge-passed = バーンインに合格しました
burn-in-badge-failed = バーンインの失敗
burn-in-badge-stopped = 停止
burn-in-badge-running = 焼き付き { $percent }%
burn-in-counter = カウンタ
burn-in-before = 前に
burn-in-after = 後
burn-in-bad-blocks = 不良ブロックが見つかりました
burn-in-counter-reallocated = 置き換えられたセクター
burn-in-counter-pending = 不安定なセクター
burn-in-counter-uncorrectable = 読み取り不可能なセクター
burn-in-counter-crcErrors = ケーブルエラー
burn-in-counter-mediaErrors = メディアエラー
burn-in-smart-test = 完全なセルフテスト
burn-in-smart-passed = 合格した
burn-in-smart-failed = 失敗
burn-in-smart-unavailable = 利用不可
step-smart-test = セルフテストを開始しています…
step-burn-in-start = バーンインを開始しています…
step-burn-in-stop = 焼き付きを停止しています…
plan-step-smart-test = セルフテストを開始する
plan-step-burn-in-start = バックグラウンドでバーンインを開始する
plan-step-burn-in-stop = 焼き付きを停止する
plan-burn-in-estimate = 約{ $hours }時間
plan-takes = かかる
alerts-change = { $name } を変更します
alerts-remove-title = { $name } を削除しますか?
alerts-remove-body = サーバーはそこで通知の送信を停止します。設定とシークレットは削除されます。
alerts-needs-fields = オプションではないフィールドに入力します。
alerts-needs-event = 送信する項目を少なくとも 1 つにチェックしてください。
alerts-summary-needs-service = まずサービスを追加してください
alerts-allow-lan = ローカルネットワークを許可する
alerts-allow-lan-warning = セルフホスト型 ntfy、Gotify、Webhook、またはメール リレーのプライベート LAN アドレス (RFC1918 / ULA) への配信を許可します。ループバック アドレスとリンクローカル アドレスはブロックされたままになります。
settings-maintenance-description = ログ、バックアップ、再起動、シャットダウン。
disk-checks-hdd = ハードディスク
disk-checks-ssd = SSDs
disk-checks-temperature-hint = ウォームは警告します。熱すぎるとエラーになります。
disk-checks-warm = 暖かい
disk-checks-hot = 暑すぎる
disk-checks-invalid = 温める温度は、熱すぎる温度未満、25 ～ 95 °C でなければなりません。
disk-test-quick = 素早い
disk-test-full = 満杯
disk-test-passed = 合格した
disk-test-just-now = ちょうど今
disk-test-hours-ago = { $hours ->
    [one]1時間前
   *[other]{ $hours }時間前
}
disk-test-days-ago = { $days }日前


## Power: UPS, power button, disk spin-down
power-title = 電源
power-description = 電源が落ちたときの動作、電源ボタンの動作、アイドル状態のハードドライブが休止状態になったときの動作。
power-unavailable = 電源設定が利用できない
power-ups = UPS
power-ups-off-hint = UPS は、短期間の停電でもサーバーの稼働を維持し、バッテリーが切れる前にサーバーを正常にシャットダウンします。
power-ups-unreachable = サーバーが UPS にアクセスできません
power-ups-state-mains = 主電源で
power-ups-state-battery = バッテリー駆動
power-ups-state-low = バッテリー残量が少ない
power-ups-state-unknown = 状態不明
power-ups-charge = { $n }% 充電されました
power-ups-runtime = バッテリー持続時間は約{ $n }分
power-ups-badge-mains = 主電源
power-ups-badge-battery = バッテリー駆動
power-ups-badge-low = バッテリー残量が少ない
power-ups-badge-unknown = 不明
power-ups-badge-unreachable = 到達不能
power-ups-shutting-down = シャットダウン中
power-ups-replace = バッテリーを交換してください
power-ups-set-up = 設定…
power-ups-change = 変化…
power-ups-title = UPS
power-ups-connection = サーバーが UPS を読み取る方法
power-ups-mode-off = UPSなし
power-ups-mode-usb = USB ケーブル
power-ups-mode-network = ネットワーク経由
power-ups-mode-off-hint = サーバーは UPS を監視しません。
power-ups-mode-usb-hint = UPS の USB ケーブルはこのサーバーに接続されています。ほとんどの APC、Cyber​​Power、および Eaton モデルが動作します。
power-ups-mode-network-hint = 別のマシン (NAS、ルーター、または別のサーバー) が UPS に接続され、それを NUT と共有します。
power-ups-host = UPSを共有するマシン
power-ups-port = ポート
power-ups-name = そのマシン上の UPS 名
power-ups-name-hint = 多くの場合「アップ」。他のマシンの設定にはそれが表示されます。
power-ups-user = ユーザー
power-ups-password = パスワード
power-ups-rules = バッテリーでシャットダウンする
power-ups-rules-hint = これらのいずれかに達すると、サーバーはすぐに正常にシャットダウンします。アプリと共有が最初に停止します。
power-ups-rule-charge = バッテリーが消耗したとき
power-ups-rule-runtime = バッテリーがこれほど残っている場合
power-ups-rule-after = バッテリーで長時間稼働した後、
power-ups-rule-off = 一度もない
power-ups-no-rule = ルールはなく、UPS 自体が電源を切るまでサーバーは動作し続けます。
power-ups-computers = 同じ UPS 上のコンピュータ
power-ups-computers-hint = これらのペアになっているコンピューターも、サーバーの少し前にシャットダウンするように指示されます。独自のバッテリーで動作するラップトップは電源を入れたままになります。
power-ups-computers-none = まだペアリングされたコンピュータがありません。
power-ups-share = この UPS をネットワーク上で共有します
power-ups-share-hint = 同じ UPS 上の他のマシンはそれを監視し、時間内にシャットダウンできます (NUT、ポート 3493)。
power-ups-share-server = サーバ
power-ups-share-ups = UPS名
power-ups-share-after-save = 保存すると、アドレスとパスワードがここに表示されます。
power-ups-save = 保存
power-ups-saved = UPS設定が保存されました
power-ups-turned-off = サーバーは UPS を監視しなくなりました
power-button = 電源ボタン
power-button-hint = 短く押すとどうなるか。これを押し続けると、常にサーバーがオフになります。
power-button-poweroff = シャットダウン
power-button-reboot = 再起動
power-button-ignore = 何もない
power-spin-down = アイドル状態のハードドライブをスピンダウンする
power-spin-down-hint = 休んでいるハードドライブは消費電力が少なくなり、動作温度も低くなります。休憩後に最初のファイルを開くには数秒かかります。
power-spin-down-none = スピンダウンするハードドライブはありません。 SSD には休息の必要はありません。
power-spin-never = 一度もない
power-minutes = { $n }分
power-hours = { $n ->
    [one]1時間
   *[other]{ $n }時間
}
power-disk-default = デフォルト ({ $time })
power-disk-spin-down = { $disk } のスピンダウン
power-disk-asleep = 休憩中
power-disk-refused = このドライブはスピンダウン タイマーを受け入れません
power-save = 電源設定を保存する
power-saved = 電源設定が保存されました
power-not-saved = 電源設定が保存されませんでした
disk-asleep = 休憩中

## Settings backup
config-backup = 設定のバックアップ
config-backup-hint = アカウント、共有、プール、アプリ、通知を 1 つの暗号化されたファイルに保存するため、新しいシステム ディスクを同じ方法でセットアップできます。プール上のファイルは含まれません。
config-backup-download = ダウンロード…
config-backup-title = 設定のバックアップをダウンロードする
config-backup-intro = ファイルを暗号化するためのパスフレーズを選択します。復元するにはこれが必要になります。誰もあなたの代わりにそれを回復することはできません。
config-backup-passphrase = パスフレーズ
config-backup-passphrase-hint = 少なくとも 12 文字。無関係な単語をいくつか使うと効果的です。
config-backup-confirm = パスフレーズをもう一度
config-backup-password = 現在のパスワード
config-backup-short = 少なくとも 12 文字を使用してください。
config-backup-differ = パスフレーズが一致しません。
config-backup-done = 設定のバックアップがダウンロードされました
config-backup-done-hint = このサーバー以外の場所にパスフレーズとともに保管してください。

## Restore at setup
setup-restore-question = 古いシステムディスクから移動しますか?
setup-restore = 設定のバックアップを復元する
setup-restore-again = バックアップを再度復元します
setup-restore-discard = 未完了の復元を破棄する
setup-restore-discarded = 未完了の復元は破棄されます。そのプールは残ります。再度設定するまで、その共有はオフになります。今すぐサーバーをセットアップしてください。
restore-title = 設定のバックアップを復元する
restore-intro = このサーバーを元の状態に設定します。アカウント、共有、プール、アプリ、通知がファイルから返されます。
restore-file = 設定バックアップファイル
restore-pick-file = バックアップファイルを選択します。
restore-passphrase = バックアップパスフレーズ
restore-read = バックアップの読み取り
restore-reading = 読む…
restore-new-instead = 代わりに新しく始めてください
restore-check-title = このバックアップを復元しますか?
restore-check-intro = { $server }、{ $date } に保存されました。
restore-accounts = アカウント
restore-admin = { $name } (管理者)
restore-pools = プール
restore-shares = 株式
restore-apps = アプリ
restore-notifications = 通知
restore-ups = UPS
restore-none = なし
restore-apply = 復元
restore-restoring = 復元中…
restore-done-title = 設定が復元されました
restore-done-intro = アカウントの古いパスワードを使用してサインインします。
restore-apps-starting = { $apps } (開始、数分かかる場合があります)
restore-needs-attention = 注意が必要です
restore-pair-again = ペアリングされたコンピューターとリンクされたサーバーは、再度ペアリングする必要があります。
restore-sign-in = サインイン
restore-back = 戻る
restore-choose = ファイルを選択してください…
restore-no-file = ファイルが選択されていません
power-drives = { $n ->
    [one]ハードドライブ1台
   *[other]{ $n } ハードドライブ
}
power-drives-own = { $n }と{ $n ->
    [one]独自の設定
   *[other]独自の設定
}
power-drives-resting = { $n }は今休んでいます
power-disk-pool = プール{ $pool }
power-ups-show = パスワードを表示
power-ups-hide = パスワードを隠す
power-ups-copy = パスワードをコピーする
power-ups-copied = パスワードがコピーされました
restore-connect-first = 開始する前に、プールのディスクを接続します。ディスクが接続されていないプールは、その共有とともに除外されます。
restore-pool-found = ディスクが見つかりました
restore-pool-missing = ディスクが接続されていません
restore-pool-array = セットアップ後に再度採用する
restore-pool-restored = 復元済み
restore-pool-skipped = 復元されていない
restore-disks-missing = { $pools } のディスクが接続されていません
restore-disks-missing-hint = それらを接続してバックアップを再度読み取るか、それらを使用せずに復元して、後でインポートからインポートします。
restore-pool-not-connected = プール { $pool } は、ディスクが接続されていないため復元されませんでした。接続してインポートから追加します。
restore-array-again = 配列 { $pool } は、インポートから再度採用すると元に戻ります。
restore-pool-failed = プール { $pool } をインポートできませんでした ({ $why })。
config-backup-done-file = { $file } として保存されました。
burn-in-badge-incomplete = バーンインが不完全
burn-in-result-incomplete = バーンインが不完全
restore-pool-other-system = 別のシステムで使用されている
restore-pool-imported = すでにここにいます
restore-pool-conflict = 名前はすでに使用されています
restore-pool-conflict-notice = 同じ名前の別のプールが接続されています ({ $pools })。切断してから、バックアップを再度読み取ります。
restore-pool-not-approved = プール { $pool } は選択されなかったため、インポートされませんでした。後でインポートから追加できます。
restore-approve-title = 別のシステムによって最後に使用されたプール
restore-approve-hint = これらのプールをインポートする前に、他のシステムの電源がオフになっていることを確認してください。不明な場合は、後でインポートできます。
restore-approve-pool = { $pool } をインポート

## Network
net-title = ネットワーク
net-description = サーバーの名前、ホーム ネットワークへの接続、および他の場所からサーバーにアクセスする方法。
net-unavailable = ネットワーク設定が利用できません
net-name-title = 名前
net-name-hint = ホーム ネットワーク上のコンピュータは、{ $host } としてネットワークに到達します。
net-rename = 名前を変更…
net-rename-title = サーバーの名前を変更する
net-rename-name = 新しい名前
net-rename-hint = 小文字、数字、ハイフン (「attic」など)。
net-rename-effect-address = ダッシュボードが新しい名前に移動します。そこで再度サインインします。
net-rename-effect-certificate = サーバーは新しい証明書を取得します。古いブラウザを信頼していたブラウザには、次の画面で提供される新しいブラウザが必要です。
net-rename-effect-devices = ペアリングされているコンピュータは自動的に切り替わります。オフになっているものは再度ペアリングする必要があります。
net-renamed-title = 現在のサーバーは { $name } です
net-renamed-body = { $host } にあるダッシュボードを開きます。ペアリングされたコンピュータが通知されました。
net-renamed-ca = ブラウザが古い証明書を信頼した場合は、新しい証明書をダウンロードして、同じ方法で信頼します。
net-renamed-download = 新しい証明書をダウンロードする
net-renamed-open = { $host } を開く
net-interfaces = 接続
net-interfaces-hint = サーバーがホーム ネットワークにどのように接続されているか。変更後は 2 分間それを維持する必要があり、そうでない場合は元に戻されます。
net-primary = 主接続
net-settings = 設定…
net-remove = 取り除く…
net-remove-title = { $name } を削除しますか?
net-kind-ethernet = 有線
net-kind-wifi = Wi-Fi
net-kind-bond = ボンド
net-kind-bridge = 橋
net-kind-vlan = VLAN
net-kind-wireguard = ワイヤーガード
net-state-connected = 接続済み
net-state-connecting = 接続中
net-state-disconnected = 接続されていません
net-state-unavailable = ケーブルなし
net-state-unmanaged = 別の場所で管理
net-gbps = { $n } Gb/秒
net-mbps = { $n } MB/秒
net-port-of = { $name } の一部
net-ports = ポート { $ports }
net-vlan-on = { $parent } 上の VLAN { $id }
net-auto = 自動
net-fixed = 修理済み
net-off = オフ
net-address = 住所
net-address-hint = 192.168.1.20/24 などのプレフィックスを付けます。
net-gateway = ゲートウェイ
net-dns = DNS サーバー
net-dns-override = DNS サーバー (オプション)
net-dns-hint = カンマで区切ります。空: ルーターのもの。
net-auto-hint = ルーターはアドレス (DHCP) を与えます。同じ状態を維持するには、そこに予約してください。
net-v6-off-hint = サーバーはこの接続で IPv6 を使用しません。
net-mtu = MTU
net-mtu-hint = 自動の場合は空です。ネットワーク上のすべてのデバイスがジャンボ フレームをサポートしている場合、ジャンボ フレームの場合は 9000。
net-revert-note = その後ダッシュボードがサーバーにアクセスできなくなった場合、2 分後に古い設定が自動的に戻ります。
net-address-title = { $name }の設定
net-review-title = ネットワークを変更しますか?
net-apply = 適用
net-applied = 適用済み。このページからの変更は 2 分以内にしてください。
net-bond-add = 2 本のケーブルを併用して…
net-bond-title = ケーブルを組み合わせて使用​​する ({ $name })
net-bond-mode = モード
net-bond-active-backup = フェイルオーバー
net-bond-lacp = リンクアグリゲーション（LACP）
net-bond-balance-alb = 負荷分散
net-bond-active-backup-hint = 1 本のケーブルがトラフィックを伝送します。失敗した場合は別のものが引き継ぎます。どのスイッチでも動作します。
net-bond-lacp-hint = ケーブルは連携して帯域幅を拡大します。スイッチは LACP をサポートし、これらのポートに対して LACP がオンになっている必要があります。
net-bond-balance-alb-hint = スイッチのサポートなしでトラフィックをケーブル上に分散します。
net-bond-members = 接続
net-vlan-add = VLAN を追加…
net-vlan-title = VLANの追加
net-vlan-parent = オン
net-vlan-id = VLAN ID
net-vlan-id-hint = 1 ～ 4094 (スイッチでの設定どおり)。
net-share-title = VM およびアプリとの共有
net-share-description = 有線接続上のブリッジにより、仮想マシンとアプリはホーム ネットワーク上に独自のアドレスを持つことができます。
net-share = VM およびアプリとネットワーク接続を共有する
net-share-on = { $port } に { $name } をブリッジします。
net-share-off = オフ。 VM は独自のプライベート ネットワークを使用します。
net-share-title-dialog = ネットワーク接続を共有しますか?
net-share-confirm = 共有
net-share-stop-title = ネットワーク接続の共有を停止しますか?
net-share-stop = 共有を停止する
net-pending-title = 新しいネットワーク設定を維持しますか?
net-pending-body = 変更: { $what }。それらを保持しない場合、古い設定が { $time } に戻ります。
net-reconnecting = サーバーに再接続中…
net-keep = 保つ
net-undo = 元に戻す
net-kept = 新しいネットワーク設定が保持されます
net-undone = 古いネットワーク設定が戻ってきました
net-decide-failed = それはうまくいきませんでした
net-tailscale-title = Tailscale を使用するとどこからでもアクセスできます
net-tailscale-hint = Tailscale アプリをインストールします。サーバーはルーターのポートを開かずにテールネットに参加します。
net-tailscale-open = テイルスケイルを入手…
plan-net-interface = 繋がり
plan-net-fixed = { $address }、ゲートウェイ { $gateway }
plan-net-bond = ボンド
plan-net-address-from = のアドレスを受け取ります
plan-net-bridge = 橋
plan-net-bridge-detail = { $port } 上のサーバーの接続は、共有ブリッジ ({ $name }) に移動します。
plan-net-remove = 削除します
plan-net-ports-back = { $ports } 独自の接続を取得します
plan-net-cuts-off = この接続はダッシュボードを伝送します。変更が行われる間、ダッシュボードは一時的に切断されます。
plan-net-revert = その後ダッシュボードがサーバーにアクセスできない場合は、{ $seconds } 秒後に古い設定が戻ります。

## VPN
vpn-title = VPN (ワイヤーガード)
vpn-description = 自宅から離れた場所からサーバーにアクセスします。ペアリングされたコンピュータは自動的に接続します。ここに電話やその他のラップトップを追加します。
vpn-unavailable = VPN 設定は使用できません
vpn-off = オフ
vpn-off-hint = オンにすると、どこからでもダッシュボード、共有、アプリにアクセスできます。
vpn-set-up = 設定…
vpn-change = 変化…
vpn-on = { $endpoint } に放送
vpn-reach-server = ピアはこのサーバーにのみ到達します。
vpn-reach-lan = ピアはこのサーバーとホーム ネットワーク ({ $networks }) に到達します。
vpn-not-running = 稼働していない
vpn-router = ルーターのポートを転送する
vpn-router-hint = ルーターの UDP ポート { $port } をこのサーバーに転送しないと、ピアは外部から接続できません。
vpn-add = 電話またはラップトップを追加…
vpn-peer-name = 名前
vpn-peer-name-placeholder = アンナの電話
vpn-add-hint = 次の画面には、WireGuard アプリの QR code が 1 回表示されます。
vpn-add-create = 作成
vpn-added-title = { $name }を接続してください
vpn-added-scan = WireGuard アプリで、トンネルを追加してこのコードをスキャンするか、ファイルをインポートします。
vpn-added-once = このコードはデバイスの秘密キーを保持します。それは今だけ示されています。サーバーはそれを保持しません。
vpn-added-download = ファイルをダウンロードする
vpn-added-done = 完了
vpn-qr = WireGuard 構成の QR code
vpn-peer-seen = 最後に見たのは{ $when }
vpn-peer-never = 決して接続されていません
vpn-peer-paired = ペアリングされたコンピュータ
vpn-peer-remove = 削除
vpn-peer-remove-title = VPN から { $name } を削除しますか?
vpn-peer-removed = { $name } が VPN から削除されました
vpn-no-peers = 携帯電話やラップトップはまだありません
vpn-no-peers-hint = QR code を取得するには 1 つ追加します。
vpn-settings-title = VPN
vpn-settings-save = 保存
vpn-settings-saved = VPN 設定が保存されました
vpn-enabled = VPN に
vpn-endpoint = 自宅のインターネットアドレス
vpn-endpoint-hint = 電話機がダイヤルする名前またはアドレス (動的な DNS 名など)。ルーターに届く必要があります。
vpn-port = ポート
vpn-port-hint = ルーター上で転送する UDP ポート。 51820が普通です。
vpn-lan = ホームネットワークにも到達
vpn-lan-hint = ピアは、このサーバーだけでなく、自宅のプリンター、ルーター、その他のデバイスも使用できます。
plan-vpn-on = { $endpoint }:{ $port } にオン
plan-vpn-off = オフ;すべてのピアが切断される
plan-vpn-lan-yes = はい、このサーバー経由で
plan-vpn-lan-no = いいえ、このサーバーのみです
net-advanced = 詳細
net-rename-confirm = 名前を変更
net-share-explain = サーバーの有線接続は共有ブリッジに移動するため、仮想マシンとアプリはホーム ネットワークに直接参加できます。
net-share-effect-move = サーバーはそのアドレスを保持します。ルーターは同じデバイスを認識します。
net-share-effect-drop = 変更が行われる間、ダッシュボードが一時的に下がります。
net-share-effect-vms = 「ホーム ネットワーク」に設定された VM とアプリは、ルーターからアドレスを取得します。
vpn-peers = 電話とラップトップ
vpn-peer-remove-button = 取り除く…
nav-automation = オートメーション

## Virtual machines

nav-vms = 仮想マシン
nav-system-devices = システムデバイス
vms-title = 仮想マシン
vms-description = { $count ->
    [0]このサーバー上で Windows、Linux、およびその他のシステムを実行します
   *[other]{ $running }/{ $count } が実行中
}
vms-machines = 機械
vms-library = ISO ライブラリ
vms-new = 新しい VM
vms-unavailable = 仮想マシンが利用できない
vms-no-kvm = このサーバーは仮想マシンを実行できません
vms-none = 仮想マシンはまだありません
vms-none-hint = ISO ライブラリ内のインストーラー イメージから作成します。
vms-need-pool = 仮想マシンはプール上に存在します。まずプールを作成します。
vms-jobs = 進行中
vms-templates = テンプレート
vms-templates-hint = 新しい VM の開始点。テンプレートを開始できません。
vms-autostart-badge = サーバーから始める
vm-size = { $cpus ->
    [one]1 CPU
   *[other]{ $cpus } CPU
}· { $memory }
vm-state-running = 実行中
vm-state-paused = 一時停止
vm-state-shuttingDown = シャットダウン中
vm-state-stopped = オフ
vm-state-crashed = クラッシュしました
vm-state-unavailable = 利用不可
vm-os-windows11 = Windows 11
vm-os-linux = Linux
vm-os-generic = その他のシステム
vm-os-windows11-hint = UEFI と Secure Boot、TPM、および VirtIO ドライバー
vm-os-linux-hint = 現在のすべてのディストリビューションがサポートする高速 virtio デバイス
vm-os-generic-hint = 追加のドライバーなしで動作するエミュレートされたデバイス
vm-template = テンプレート
vm-back = 仮想マシンに戻る
vm-unavailable = この仮想マシンは使用できません
vm-tabs = 仮想マシン
vm-tab-overview = 概要
vm-tab-console = 画面
vm-tab-hardware = ハードウェア
vm-tab-snapshots = スナップショット
vm-tab-backups = バックアップ
vm-tab-logs = ログ
vm-tab-settings = 設定
vm-about = 情報
vm-addresses = ネットワークアドレス
vm-no-address = 住所はまだ報告されていません
vm-overview-stopped = VM の実行中にライブフィギュアが表示されます。
vm-change = 変化…
vm-remove = 削除
vm-save = 保存
vm-saved = 保存されました
vm-next = 次へ
vm-working = 働く…
vm-used-by = { $vms } が使用
vm-rate = { $rate }/s
vm-plan-vm = 仮想マシン
vm-name = 名前
vm-name-hint = 文字で始まる小文字、数字、ダッシュ。
vm-name-invalid = 文字で始まる小文字、数字、ダッシュを使用してください。
vm-name-taken = この名前の VM が存在します。
vm-pool = プール
vm-pool-hint = VM のディスク、ファームウェア設定、TPM がここに保存されるため、スナップショットとバックアップにはそれらが含まれます。
vm-deleted = { $name } が削除されました

## Power

vm-action-start = 開始
vm-action-shutdown = シャットダウン
vm-action-reboot = 再起動
vm-action-pause = 一時停止
vm-action-resume = 再開
vm-action-force-off = 強制オフ
vm-action-reset = リセット
vm-power-done-start = { $name } が開始されます
vm-power-done-shutdown = { $name } はシャットダウンしています
vm-power-done-reboot = { $name } が再起動しています
vm-power-done-pause = { $name } は一時停止中です
vm-power-done-resume = { $name } が再び実行中です
vm-power-done-force-off = { $name } がオフになりました
vm-power-done-reset = { $name } がリセットされました
vm-power-failed = { $name } はそれに応答しませんでした
vm-force-off-title = { $name } を強制的にオフにしますか?
vm-force-off-body = これは電源コードを引っ張るのと同じです。 VM 内の保存されていない作業内容は失われるため、次回の起動時にファイル システムを確認する必要がある場合があります。

## Live figures

vm-stat-cpu = CPU
vm-stat-cpu-detail = { $count ->
    [one]仮想CPUの
   *[other]{ $count } 仮想 CPU のうち
}
vm-stat-memory = メモリ
vm-stat-memory-detail = { $total }の
vm-stat-disk = ディスク
vm-stat-disk-detail = 読み取り { $read }/s · 書き込み { $write }/s
vm-stat-network = ネットワーク
vm-stat-network-detail = ↓ { $down }/s · ↑ { $up }/s

## Screen

vm-console-idle = 接続されていません
vm-console-connecting = 接続中…
vm-console-connected = 接続済み
vm-console-closed = 切断されました
vm-console-failed = 接続が失われました
vm-console-off = VM がオフになっています
vm-console-lost = VM の画面への接続が失われました。
vm-console-stopped = VM を起動して画面を表示します。
vm-console-cad = Ctrl+Alt+Del
vm-console-fullscreen = 全画面表示
vm-console-reconnect = 再接続
vm-console-hint = 画面はダッシュボードの安全な接続を通じて中継されます。クリックして入力します。外側をクリックするまで、キーは VM に移動します。

## Hardware

vm-hw-stop-first = VM をシャットダウンしてハードウェアを変更します。実行中に、CD/DVD ドライブを変更したり、メモリが調整可能な場合はメモリを変更したりできます。
vm-hw-processor = プロセッサとメモリ
vm-hw-cpu-value = { $count ->
    [one]1 仮想 CPU
   *[other]{ $count } 仮想 CPU
}
vm-hw-topology = { $sockets } ソケット × { $cores } コア × { $threads } スレッド
vm-hw-pinned = { $cpus } に固定
vm-hw-balloon-on = 調整可能、{ $current } から始まります
vm-hw-balloon-off = 固定サイズ
vm-hw-hugepages = 巨大なページ
vm-hw-tpm-on = TPM 2.0
vm-hw-tpm-off = いいえTPM
vm-hw-storage = ディスクとドライブ
vm-hw-disk-volume = { $id } · { $size }
vm-hw-disk-physical = { $id } · { $model }
vm-hw-disk-used = { $used } はプールで使用されています
vm-hw-grow = 育つ…
vm-hw-passthrough = 物理ディスク
vm-hw-cdrom = CD/DVD ドライブ
vm-hw-cdrom-empty = 空の
vm-hw-cdrom-live = VM の実行中にディスクを変更することは、実際のドライブでディスクを交換することと似ています。
vm-hw-cdrom-add = ドライブの追加
vm-hw-disk-add = ディスクの追加
vm-hw-network = ネットワーク
vm-hw-nic-add = ネットワークアダプターを追加する
vm-hw-no-network = ネットワークアダプターがありません
vm-hw-mac-auto = MAC が自動的に選択されました
vm-hw-passthrough-title = パススルーデバイス
vm-hw-no-passthrough = PCI または USB デバイスはありません
vm-hw-pci-choose = PCI デバイス…
vm-hw-usb-choose = USB デバイス…
vm-hw-rom = ROM { $rom }
vm-hw-folders = 共有フォルダー
vm-hw-folders-hint = サーバー共有は、virtiofs を使用して VM をマウントできます。
vm-hw-no-folders = 共有フォルダーはありません
vm-hw-folder-add = 共有フォルダーを追加する
vm-hw-folder-mount = タグ { $tag } をマウントします
vm-hw-read-only = 読み取り専用
vm-hw-apply = 適用
vm-hw-done = { $name } が変更されました
vm-hw-cpu-title = { $name } のプロセッサ
vm-hw-memory-title = { $name }の思い出
vm-hw-firmware-title = { $name }のファームウェア
vm-hw-disk-resize = ディスクを拡張する
vm-hw-disk-remove = このディスクを { $name } から削除しますか?
vm-hw-cdrom-title = CD/DVD ドライブ
vm-hw-cdrom-remove = このドライブを削除しますか?
vm-hw-nic-title = ネットワークアダプター
vm-hw-nic-remove = このネットワークアダプターを削除しますか?
vm-hw-pci-title = { $name } 用の PCI デバイス
vm-hw-usb-title = { $name } 用の USB デバイス
vm-hw-folder-remove = このフォルダーの共有を停止しますか?
vm-firmware = ファームウェア
vm-firmware-bios = BIOS
vm-firmware-uefi = UEFI
vm-firmware-uefiSecureBoot = UEFI と Secure Boot
vm-tpm = TPM 2.0
vm-tpm-hint = エミュレートされた TPM。VM のディスクに保存されます。 Windows 11 には 1 つ必要です。
vm-cpu-sockets = ソケット
vm-cpu-cores = コア
vm-cpu-threads = コアあたりのスレッド数
vm-cpu-total = { $count ->
    [one]1 仮想 CPU
   *[other]{ $count } 仮想 CPU
}
vm-cpu-total-host = { $count ->
    [one]1 仮想 CPU
   *[other]{ $count } 仮想 CPU
}このサーバーの{ $host }
vm-cpu-invalid = 少なくとも 1 の整数を入力してください。
vm-cpu-pinning = ホスト CPU にピン留めする
vm-cpu-pinning-hint = オプション: { $count } ホスト CPU を仮想 CPU ごとに 1 つ選択します ({ $chosen } を選択)。固定しない場合、サーバーはそれらを自由にスケジュールします。
vm-cpu-chip = コア { $core }、ソケット { $socket }
vm-cpu-unpin = ピン留めしないでください
vm-memory-max = メモリ (GiB)
vm-memory-host = このサーバーには { $total } があります。 { $free } は現在無料です。
vm-memory-balloon = 調整可能なメモリ
vm-memory-balloon-hint = サーバーは、VM が使用していないメモリを取り戻すことができます。
vm-memory-current = 開始メモリ (GiB)
vm-memory-live = 実行中の VM に一度に適用されます。
vm-memory-hugepages = 巨大なページ
vm-memory-hugepages-hint = 要求の厳しいゲスト向けに、より高速なメモリを提供します。 VM の実行中に予約されます。調整可能なメモリは付いていません。
vm-disk-kind = 親切
vm-disk-kind-volume = プール上の新しい仮想ディスク
vm-disk-kind-physical = 物理ディスク全体
vm-disk-size = サイズ (GiB)
vm-disk-size-hint = { $pool } 上のスペースは、VM の書き込みとしてのみ使用されます。
vm-disk-grow-hint = ディスクは成長することしかできません。その後、VM 内のパーティションを拡張します。
vm-disk-format = 画像フォーマット
vm-disk-format-hint = btrfs プールで使用されます。 ZFS プールは常にボリュームを使用します。
vm-format-raw = 生（最速）
vm-format-qcow2 = qcow2
vm-disk-physical = ディスク
vm-disk-physical-hint = VM は、その上のすべてを読み取り、変更できます。
vm-disk-physical-none = 空きディスクはありません。プール内のディスク、システム ディスク、インポートされたディスクを VM に割り当てることはできません。
vm-disk-bus = 繋がり
vm-bus-virtio = VirtIO (最速)
vm-bus-sata = SATA (ドライバーなしで動作)
vm-bus-scsi = VirtIO SCSI
vm-net-mode = ネットワーク
vm-net-nat = プライベート ネットワーク (NAT)
vm-net-lan = ホームネットワーク
vm-net-bridge = 橋
vm-net-lan-on = { $iface } を介したホーム ネットワーク
vm-net-bridge-on = 橋{ $bridge }
vm-net-nat-hint = VM はサーバー経由でインターネットに接続します。ホーム ネットワーク上の何も VM に到達できません。
vm-net-lan-hint = VM はルーターから独自のアドレスを取得します。サーバー自体はこの方法ではアクセスできません。他のデバイスでも可能です。
vm-net-bridge-hint = VM はサーバー上の既存のネットワーク ブリッジに参加します。
vm-net-interface = 有線インターフェース
vm-net-uplink = { $name } (サーバーの接続)
vm-net-bridge-name = 橋
vm-net-model = ネットワークカード
vm-nic-virtio = VirtIO (最速)
vm-nic-e1000e = Intel e1000e (ドライバーなしで動作)
vm-net-mac = MACアドレス
vm-net-mac-hint = 自動的に選択するには空のままにします。
vm-pci-hint = 1 つの IOMMU グループ内のデバイスは、まとめて VM にのみ割り当てることができるため、1 つを選択するとそのグループが選択されます。計画には他にも知っておくべきことがすべて記載されています。
vm-pci-group = IOMMU グループ { $id }
vm-pci-no-group = IOMMUグループに属していない
vm-pci-rom = オプションROM(vBIOS)
vm-pci-rom-none = カード自体の
vm-pci-rom-hint = 一部の GPU では、VM で起動するために ROM ファイルが必要です。 ISO ライブラリに ROM をアップロードします。
pci-kind-gpu = GPU
pci-kind-audio = オーディオ
pci-kind-usb = USB コントローラー
pci-kind-network = ネットワーク
pci-kind-storage = ストレージ
pci-kind-bridge = 橋
pci-kind-other = その他
pci-no-driver = ドライバーがいない
pci-host-use = サーバーにはそれが必要です: それ { $use }
vm-usb-none = USB デバイスが接続されていません。
vm-usb-detail = { $id } (ポート { $port })
vm-usb-hint = 選択されたデバイスはその ID によって照合されるため、VM に従って任意のポートに接続されます。 VM は接続されていないときでも起動します。
vm-folder-share = 共有
vm-folder-tag = マウントタグ
vm-folder-tag-hint = Linux の場合: mount -t virtiofs { $tag } /mnt

## Snapshots and copies

vm-snap-title = { $count ->
    [0]スナップショットはありません
    [one]1 スナップショット
   *[other]{ $count } スナップショット
}
vm-snap-description = スナップショットでは、ディスク、ファームウェア設定、TPM、および構成が現在の状態に維持されます。
vm-snap-none = 危険なことを試す前にスナップショットを撮りましょう。
vm-snap-used = { $used } を使用します
vm-snap-while-running = ランニング中に撮影
vm-snap-take = スナップショットを撮る
vm-snap-take-title = { $name } のスナップショット
vm-snap-taken = { $name } のスナップショットを取得しました
vm-snap-label = ラベル
vm-snap-label-placeholder = アップデート前
vm-snap-running-hint = VM は実行中です。スナップショットは突然の電源切断のようなものです。クリーンな状態にするために、最初にシャットダウンします。
vm-snap-rollback = ロールバック
vm-snap-rollback-title = { $name } を元に戻しますか?
vm-snap-rollback-hint = VM は { $when } 上の状態に戻ります。それ以降の変更は失われます。
vm-snap-rollback-later = { $count ->
    [one]新しいスナップショットも削除されます。
   *[other]{ $count } という新しいスナップショットも削除されます。
}
vm-snap-rolled-back = { $name } はロールバックされました
vm-snap-delete-title = このスナップショットを削除しますか?
vm-snap-deleted = スナップショットが削除されました
vm-copies-title = コピー
vm-copies-hint = クローンは、同じディスクを持つ新しい VM です。テンプレートは、新しい VM の開始点です。
vm-copies-template-hint = このテンプレートから作成された新しい VM は、そのコピーとして開始されます。
vm-copies-clone = クローン
vm-copies-clone-hint = 新しいネットワーク アドレスと ID を持つ新しい VM。
vm-copies-clone-button = クローン…
vm-copies-clone-title = クローン{ $name }
vm-copies-template = テンプレートとして保存
vm-copies-template-row-hint = このような VM をさらに作成するためのコピーを開始できません。
vm-copies-template-button = テンプレートとして保存
vm-copies-template-title = { $name } のテンプレート
vm-copies-from-template = このテンプレートからの新しい VM
vm-copies-from-template-hint = このテンプレートのディスクとハードウェアから始まります。
vm-copies-new-vm = 新しい VM…
vm-copies-as-template = テンプレにしてみろよ
vm-copies-as-template-hint = テンプレートを開始できません。新しい VM はそれらから作成されます。
vm-copies-done = { $name } が作成されました
vm-copies-dependents = これから作られました: { $vms }
vm-copies-dependents-hint = これらはディスク ブロックを共有しているため、この VM が存在する間は削除できません。

## Backups

vm-backup-title = バックアップ
vm-backup-description = VM のディスク、ファームウェア設定、TPM、およびプール上の構成のコピー (すべてのファイルに SHA-256 が付いています)。
vm-backup-schedule-off = スケジュールされたバックアップはありません
vm-backup-schedule-daily = 毎日 { $hour } にプール「{ $pool }」に行き、{ $keep } を維持します
vm-backup-schedule-weekly = { $day } ごとに { $hour } でプール「{ $pool }」に移動し、{ $keep } を維持します
vm-backup-schedule-hint = その時点では停止していたサーバーも、起動すると追いつきます。
vm-backup-schedule-title = { $name } のスケジュールされたバックアップ
vm-backup-schedule-on = スケジュールに従ってバックアップする
vm-backup-schedule-saved = スケジュールを保存しました
vm-backup-frequency = どのくらいの頻度で
vm-backup-daily = 毎日
vm-backup-weekly = 毎週
vm-backup-weekday = 日
vm-backup-hour = 時刻
vm-backup-keep = 保存しておきたいバックアップ
vm-backup-pool = プール
vm-backup-pool-hint = バックアップは、このプールの vm-backups データセットに保存されます。
vm-backup-same-pool = VM 自体のプール上のバックアップは、そのプールとともに失われます。別のプールがある場合は、それを選択します。
vm-backup-physical = VM に与えられた物理ディスクはバックアップされません。
vm-backup-now = 今すぐバックアップしてください
vm-backup-now-title = { $name } をバックアップします
vm-backup-started = { $name } をバックアップしています
vm-backup-list = { $count ->
    [0]バックアップなし
    [one]1 つのバックアップ
   *[other]{ $count } バックアップ
}
vm-backup-none = まだバックアップはありません。
vm-backup-where = プール「{ $pool }」・{ $size }
vm-backup-incomplete = 不完全
vm-backup-files = { $count ->
    [one]1 つのファイルとその SHA-256
   *[other]{ $count } ファイルとその SHA-256
}
vm-backup-restore = 復元する…
vm-backup-restore-title = バックアップを復元する
vm-backup-restore-hint = VM を { $when } 上の状態に新しい VM として復元します。
vm-backup-restore-name-hint = 新しい名前を使用するか、最初に元の VM を削除して独自の名前で復元します。
vm-backup-restore-started = { $name } を復元しています
vm-backup-delete-title = このバックアップを削除しますか?
vm-backup-deleted = バックアップが削除されました
vm-job-backup = { $vm } をバックアップしています
vm-job-restore = { $vm } を復元しています

## Settings

vm-settings-start = 起動
vm-settings-autostart = サーバーから始める
vm-settings-autostart-on = サーバーから始まります
vm-settings-autostart-off = サーバーから始まりません
vm-settings-autostart-hint = サーバーのストレージの準備ができた後、VM は最も低いものから順に起動します。
vm-settings-autostart-detail = { $order } を注文し、次の VM まで { $delay } 秒待機します
vm-settings-start-title = { $name } を開始します
vm-settings-order = 注文
vm-settings-order-hint = 低いほうが先に始まります。
vm-settings-delay = その後待機します (秒)
vm-settings-delay-hint = 次の VM を起動する前。
vm-settings-about = この VM について
vm-settings-no-description = 説明なし
vm-settings-description = 説明
vm-settings-description-title = 説明
vm-settings-created = { $when } を作成しました
vm-settings-is-template = これはテンプレートです
vm-settings-make-template = テンプレートに変換
vm-settings-is-template-hint = VM に戻して起動します。
vm-settings-make-template-hint = この VM 自体がテンプレートになります。何もコピーされません。起動できなくなり、そこから新しい VM が作成されます。
vm-settings-template-do = 変換する
vm-settings-template-undo = VMの作成
vm-settings-template-do-title = { $name } をテンプレートに変換しますか?
vm-settings-template-undo-title = { $name } を VM に戻しますか?
vm-settings-danger = 削除
vm-settings-delete = この VM を削除します
vm-settings-delete-hint = 仮想ディスクとスナップショットは削除されます。割り当てられた物理ディスクは変更されません。バックアップは保存されます。
vm-settings-delete-button = VMの削除
vm-settings-delete-title = { $name } を削除しますか?
vm-logs-empty = まだ何も記録されていません。
vm-logs-refresh = 更新

## New VM

vm-create-title = 新しい仮想マシン
vm-create-step = ステップ { $step }/{ $count }: { $name }
vm-create-steps = ステップ
vm-create-step-os = システム
vm-create-step-basics = 名前とインストーラ
vm-create-step-cpu = プロセッサとメモリ
vm-create-step-storage = ディスク
vm-create-step-network = ネットワーク
vm-create-no-pool = まずプールを作成します。仮想マシンはプール上に存在します。
vm-create-no-library = 最初にインストーラー イメージを ISO ライブラリに追加するか、空のドライブで VM を作成します。
vm-library-open = ISO ライブラリを開く
vm-create-iso = インストーラーイメージ
vm-create-no-iso = なし (空のドライブ)
vm-create-iso-hint = ISO ライブラリから。
vm-iso-downloading-name = { $name } (ダウンロード中)
vm-create-drivers-offer = Windows には、高速ディスクとネットワーク用の VirtIO ドライバーが必要です。
vm-create-drivers-download = ダウンロードしてください
vm-create-drivers-downloading = VirtIO ドライバーをライブラリにダウンロードします。これらは 2 番目のドライブとして接続されています。
vm-create-drivers-ready = VirtIO ドライバーは 2 番目のドライブとして接続されます。
vm-create-more-later = 固定、ヒュージ ページ、パススルー、共有フォルダーは、存在すると VM の [ハードウェア] タブに表示されます。
vm-create-virtio-windows = Windows セットアップは、VirtIO ドライブからドライバーをロードした後でのみ VirtIO ディスクを認識します (「ドライバーのロード」)。
vm-create-drives = CD/DVD ドライブ: { $isos }
vm-create-review = { $name } を作成しますか?
vm-create-confirm = VMの作成
vm-created = { $name } が作成されました

## ISO library

vm-lib-title = ISO ライブラリ
vm-lib-setup-title = ISO ライブラリをセットアップする
vm-lib-setup-hint = インストーラー イメージと GPU ROM は、プール上のデータセットに保存されます。
vm-lib-need-pool = まずプールを作成します。
vm-lib-setup = 設定
vm-lib-setup-pool-hint = ライブラリは、このプール上のデータセット vm-library です。
vm-lib-ready = ISO ライブラリの準備が完了しました
vm-lib-images = { $count ->
    [0]インストーラーイメージ
    [one]1 インストーラーイメージ
   *[other]{ $count } インストーラー イメージ
}
vm-lib-description = { $dataset }に保管
vm-lib-empty = 図書館は空です
vm-lib-empty-hint = このコンピュータから ISO をアップロードするか、アドレスを指定してダウンロードします。
vm-lib-upload = ISO をアップロード
vm-lib-download = ダウンロード
vm-lib-download-title = ISO をダウンロード
vm-lib-url = 住所
vm-lib-file-name = 名前を付けて保存
vm-lib-file-name-hint = .iso で終わる文字、数字、ドット、ダッシュ。
vm-lib-sha = 予期された SHA-256 (オプション)
vm-lib-sha-hint = ダウンロードページから。画像が異なる場合、ダウンロードは失敗します。
vm-lib-progress = { $received }/{ $total }
vm-lib-verifying = SHA-256 を確認しています…
vm-lib-downloading = ダウンロード中
vm-lib-failed = 失敗
vm-lib-uploading = アップロード中: { $sent }/{ $total }
vm-lib-uploaded = { $name } が追加されました
vm-lib-upload-failed = { $name } は追加されませんでした
vm-lib-iso-invalid-name = { $name } は、ライブラリが受け入れる .iso ファイル名ではありません
vm-lib-rom-invalid-name = { $name } は .rom ファイルではありません
vm-lib-source = から
vm-lib-roms = { $count ->
    [0]GPU ROM
    [one]1 GPU ROM
   *[other]{ $count } GPU ROM
}
vm-lib-roms-hint = 1 つ、2 KiB ～ 4 MiB を必要とするパススルー GPU 用のオプション ROM (vBIOS) ファイル。
vm-lib-roms-empty = ROMファイルがありません
vm-lib-rom-upload = ROMのアップロード
vm-lib-remove-title = { $name } を削除しますか?
vm-lib-remove-body = ファイルがライブラリから削除されます。
vm-lib-remove-failed = ファイルは削除されませんでした

## System devices

devices-sys-title = システムデバイス
devices-sys-description = サーバーが仮想マシンに提供できるハードウェア
devices-sys-save = 次回開始時に適用してください…
devices-sys-save-title = サーバーの起動方法を変更しますか?
devices-sys-saved = 保存されました。サーバーを再起動して適用します。
devices-sys-restart = これらの設定は、サーバーの再起動時に適用されます。
devices-sys-status = 仮想化
devices-sys-iommu-on = IOMMU オン
devices-sys-iommu-off = IOMMU オフ
devices-sys-iommu-on-hint = { $count } IOMMU グループ。デバイスを通過させることができます。
devices-sys-on = オン
devices-sys-off = オフ
devices-sys-cpu = プロセッサー
devices-sys-kvm-on = ハードウェア仮想化がオンになっています。
devices-sys-iommu-option = VM がこのサーバーのハードウェアを直接使用できるようにする
devices-sys-iommu-option-hint = グラフィックス カードまたはコントローラーを VM に提供するために必要です。ファームウェアに VT-d (または AMD-Vi) が必要です。
devices-sys-pci = PCI デバイス
devices-sys-pci-hint = ブート時にデバイスを vfio-pci にバインドして、サーバー自体のドライバーがデバイスを取得しないようにします。これはほとんどの GPU で必要です。 1 つのグループ内のデバイスは互いにバインドされます。
devices-sys-pci-none = PCI デバイスはリストできません。
devices-sys-group-together = { $count } デバイスがバインドされています
devices-sys-bind = 起動時に { $name } を vfio-pci にバインドする
devices-sys-usb = USB デバイス
devices-sys-usb-hint = [ハードウェア] タブで VM に単一の USB デバイスを割り当てます。 USB コントローラー全体を指定するには、上でバインドします。
devices-sys-isolate = CPU 分離
devices-sys-isolate-hint = サーバー自体の作業を選択した CPU から切り離すことで、固定された VM が邪魔されずに実行されます。サーバーは残りを保持します。
devices-sys-isolated = CPU { $cpus } は VM 用に保持されます。サーバーは{ $left }を保持します。
devices-sys-isolated-none = VM 用に CPU は保持されません。
devices-sys-advanced = 詳細
devices-sys-acs = ACS オーバーライド
devices-sys-acs-warning = ボードがまとめた IOMMU グループを分割します。これにより、デバイス間の分離が弱くなり、VM がサーバーに存在するデバイスのメモリにアクセスする可能性があります。ご理解・ご了承いただける場合のみご利用ください。
devices-sys-acs-hint = パススルーしたいデバイスが、サーバーが必要とするものとグループを共有している場合にのみ使用します。
devices-sys-acs-unsupported = 利用できません: サーバーのカーネルには ACS オーバーライド パッチが含まれていません。

workloads-title = アプリと仮想マシン
workloads-summary = { $apps } 個の { $appsTotal } アプリと { $vms } 個の { $vmsTotal } VM が実行中
overview-vms = 仮想マシン
overview-vms-summary = { $vms }/{ $vmsTotal } が実行中
weekday-0 = 月曜日
weekday-1 = 火曜日
weekday-2 = 水曜日
weekday-3 = 木曜日
weekday-4 = 金曜日
weekday-5 = 土曜日
weekday-6 = 日曜日
vm-bus-short-virtio = VirtIO
vm-bus-short-sata = SATA
vm-bus-short-scsi = VirtIO SCSI

## Progress of VM operations
step-changing = 変化…
step-start = 起動…
step-shutdown = ゲストにシャットダウンを依頼しています...
step-force-off = オフにすると…
step-reboot = 再起動中…
step-reset = リセット中…
step-pause = 一時停止中…
step-resume = 再開中…
step-deleting = 削除中…
step-snapshotting = スナップショットを撮っています…
step-restoring = スナップショットに戻ります…
step-copying = コピー中…
step-writing = 起動設定を書き込んでいます…
step-signing = カーネルイメージを再構築して署名しています…
vm-confirm-shutdown = { $name } をシャットダウンしますか?
vm-confirm-reboot = { $name } を再起動しますか?
vm-confirm-pause = { $name } を一時停止しますか?
vm-confirm-body = ゲスト システムは、電源ボタンが押されたかのように、これを自ら実行するように求められます。
vms-machines-heading = 機械
vms-library-line = { $count ->
    [one]1 インストーラーイメージ
   *[other]{ $count } インストーラー イメージ
}· { $free }無料
vm-os-on-pool = { $os }、プール { $pool }
vm-logs-title = ログ
vm-logs-hint = 仮想化サービスからの技術ログ (最新のものから順)。
vm-create-choose = 続行するには 1 つを選択してください。
vm-cpu-count = 仮想CPU
vm-cpu-topology = ソケット、コア、スレッド
vm-settings-stop-first = まず VM をシャットダウンします。
vm-settings-delete-type = { $name } と入力して確認します
vm-snap-stop-to-roll-back = VM をシャットダウンしてスナップショットにロールバックします。
vm-lib-download-from = アドレスからダウンロード…
vm-lib-details = 詳細
vm-lib-in-use = { $vms } によって使用されます。削除するにはまずそこを削除してください
vm-lib-retry = 再試行
vm-lib-retry-failed = { $name } を再度ダウンロードできませんでした
vm-lib-failed-unknown = ダウンロードが理由もなく停止しました。
devices-sys-screen-title = サーバー独自のグラフィックスを VM に提供しますか?
devices-sys-screen-warning = 再起動後、サーバーの画面は黒いままになります。このダッシュボードからのみ管理します。
devices-sys-screen-confirm = とにかく縛ってください

## Review fixes
vm-pci-console-confirm = この VM の実行中、サーバー自体の画面は暗いままです
vm-pci-console-confirm-hint = 選択したデバイスにはサーバーの画面が表示されます。 VM の実行中に、このダッシュボードからサーバーを管理します。
vms-foreign-title = { $count ->
    [one]他の場所からの{ $pool }上のVM
   *[other]{ $pool } 上の他の場所からの { $count } VM
}
vms-foreign-hint = { $vms }。これらはインポートするまで使用されません: { $reason }
vms-foreign-import = 輸入…
vms-foreign-import-title = VM を { $pool } にインポートしますか?
vms-foreign-imported = インポートされた VM
step-importing-vms = インポート中…

smart-intro = スマート プールを使用すると、フォルダーごとに保護を選択できます。クラシック プールは 1 つのレイアウトを使用します。
smart-safe = 安全
smart-superSafe = 超安全
smart-fast = 速い
smart-safe-help = 2 つのコピーを異なるディスクに保持します。両方のコピーが正常であれば、ファイルは 1 つのディスクに障害が発生しても存続できます。
smart-superSafe-help = 3 つのコピーを異なるディスクに保持します。すべてのコピーが正常であれば、2 つのディスクに障害が発生してもファイルは存続できます。
smart-fast-help = 保護はありません。 1 つのディスクに障害が発生すると、すべての Fast フォルダに損害が発生する可能性があります。
