# enzimOS Server web UI, English.

app-name = enzimOS Сервер

## Sign-in and setup

setup-title = Настроить этот сервер
setup-intro = Создайте учетную запись администратора. Код установки отображается на мониторе, подключенном к серверу.
setup-code = Код установки
setup-name = Имя пользователя
setup-name-hint = Строчные буквы, цифры, - и _
setup-password = Пароль
setup-password-hint = Минимум 12 символов
setup-password-confirm = Повторите пароль
setup-submit = Создать администратора
setup-passwords-differ = Пароли разные.
login-title = Войдите в { $server }
login-name = Имя пользователя
login-password = Пароль
login-submit = Войти
login-code-title = Введите свой код аутентификации
login-code-intro = Откройте приложение для аутентификации и введите код для { $server }.
login-code = Шестизначный код или код восстановления
login-code-submit = Продолжить
login-back = Назад
sign-out = Выйти

## Errors, by API error code

error-wrong-credentials = Неверное имя или пароль.
error-wrong-code = Неправильный код.
error-too-many-attempts = Слишком много попыток. Повторите попытку через { $seconds } секунд.
error-sign-in-expired = Это заняло слишком много времени. Войдите снова.
error-password-too-short = Пароль слишком короткий
error-invalid-name = Используйте строчные буквы, цифры, - и _, начиная с буквы.
error-forbidden = Этот код отличается от того, что отображается на экране сервера.
error-already-set-up = У этого сервера уже есть администратор. Вместо этого войдите в систему.
error-unreachable = Сервер не отвечает.
error-generic = Что-то пошло не так ({ $code }).

## Navigation

nav-overview = Обзор
nav-notifications = Уведомления
nav-group-system = Система

## Overview

overview-title = Обзор
overview-subtitle = { $server } · работает для { $uptime }
stat-cpu = Процессор
stat-cpu-detail = { $count ->
    [one]1 ядро
   *[other]{ $count } ядер
}· загрузить { $load }
stat-memory = Память
stat-memory-detail = { $used } из { $total }
stat-network = Сеть
stat-network-value = ↓ { $down }/с
stat-network-detail = ↑ { $up }/с отправлено
stat-uptime = Бег за
stat-storage = Хранилище
stat-storage-detail = { $used } из { $size } в{ $count ->
    [one]один бассейн
   *[other]{ $count } пулы
}
stat-storage-none = Бассейнов пока нет
overview-apps = Приложения
overview-apps-all = Все приложения
overview-app-open = Открыть { $name }
overview-app-start = Запустить { $name }
overview-app-stop = Остановить { $name }
overview-pools = Бассейны
overview-pools-all = Управление пулами
overview-pool-free = { $free } свободен от { $size }
overview-disks-all = Все диски
overview-disks-summary = { $count ->
    [one]Один диск
   *[other]{ $count } диски
}, { $healthy } здоров
overview-disks-fine = Ни один диск не требует внимания
disks-title = Диски
disks-description = Каждый диск на этом сервере и что о нем сообщает SMART.
disks-empty = Диски не найдены.
disks-unavailable = Подробности о диске на данный момент недоступны.
disk-subtitle = { $device } · { $size } { $transport } { $kind }{ $temperature ->
    [none] {""}
   *[other]{" "}· { $temperature } °C
}
disk-kind-hdd = жесткий диск
disk-kind-ssd = SSD
health-good = Здоровый
health-attention = Требует внимания
health-failing = неудачно
health-unknown = Нет данных SMART
notifications-title = Уведомления
notifications-empty = Ничего нового. Disk warnings and other events appear here.
notifications-mark-read = Отметить все как прочитанное
notification-unread = Непрочитано

## Durations

uptime-days = { $days ->
    [one]1 день
   *[other]{ $days } дней
}, { $hours ->
    [one]1 час
   *[other]{ $hours } часов
}
uptime-hours = { $hours ->
    [one]1 час
   *[other]{ $hours } часов
}, { $minutes } мин.
uptime-minutes = { $minutes } мин.

## Common

cancel = Отмена
close = Закрыть
loading = Загрузка…
name-hint = Строчные буквы, цифры, - и _
name-invalid = Начните со строчной буквы; затем используйте строчные буквы, цифры, - и _.

## Storage and users navigation

nav-group-storage = Хранилище
nav-disks = Диски
pools-view = Показать
pools-tab = Бассейны ({ $count })
disks-tab = Диски ({ $count })
nav-pools = Бассейны
nav-shares = Акции
nav-snapshots = Снимки
nav-import = Импортировать
nav-files = Файлы
nav-users = Пользователи
storage-unavailable = Информация о хранилище недоступна.

## Reviewing a change

change-review = Проверка
change-back = Назад
change-planning = Проверяем диски…
change-running = Работающий…
change-review-again = Просмотрите еще раз
change-failed-unchanged = Ничего не изменилось. Просмотрите его еще раз, чтобы узнать, что теперь находит сервер.
change-failed-partial = The change started and may be incomplete. Проверьте диск, затем просмотрите его еще раз.
change-failed-unknown = Изменение не завершилось. Проверьте результат, а затем просмотрите его еще раз.
step-checking-disks = Проверяем, что это те диски, которые вы просмотрели…
step-creating = Создание…
step-importing = Импорт только для чтения…
step-mounting = Монтаж только для чтения…
step-merging = Объединение папок…
step-sharing = Делимся…
step-unsharing = Остановка акций…
step-unmounting = Размонтирование…
step-configuring = Настройка…
step-erasing = Очистка диска четности…
step-formatting = Форматирование…
step-syncing = Вычисление четности; на больших дисках это может занять несколько часов…
step-replacing = Замена…
step-resilvering = Копирование данных на новый диск; это может занять несколько часов…
step-balancing = Еще раз все отзеркалить…
step-replace-format = Форматирование нового диска…
step-replace-rebuild = Восстановление файлов по четности; это может занять несколько часов…
step-replace-check = Проверка восстановленных файлов…
step-replace-sync = Обновление четности…
plan-erases = Все на этих дисках будет удалено. Убедитесь, что серийные номера соответствуют дискам, которые вы собираетесь использовать.
plan-erases-parity = Старая четность Unraid на { $serial } удалена. Файлы на дисках с данными не трогаются. Убедитесь, что серийный номер соответствует диску, который вы собираетесь использовать.
plan-erases-replace = Все на { $serial } удалено. Диск, который он заменяет, не записывается.
plan-erases-disk = При стирании удаляются таблица разделов и подписи файловой системы на { $disk }, поэтому диск можно использовать повторно. Его файлы больше нельзя открыть, и это нельзя отменить; сами данные все еще могут быть восстановлены. Убедитесь, что { $disk } — это диск, который вы хотите стереть.
plan-from-parity = Последний раз четность обновлялась { $when }. С тех пор изменения в файлах на { $serial } теряются.
plan-replaces = Заменяет
plan-replacement = Новый диск
plan-old-missing = отсутствует
plan-old-missing-disk = Отсутствует диск
plan-from-parity-never = Паритет еще не обновлен, поэтому все файлы невозможно восстановить.
plan-from-parity-failed = Последнее обновление четности не удалось, поэтому более свежие изменения также могут быть потеряны.
plan-replace-encrypted = Новый диск тоже зашифрован. Массив по-прежнему разблокируется с помощью той же кодовой фразы Unraid.
plan-name = Имя
plan-layout = Макет
plan-layout-value = { $layout } ({ $kind })
plan-step-zfs-import = Импортируйте пул только для чтения
plan-step-zfs-mount = Открыть свои файловые системы только для чтения; зашифрованные остаются заблокированными
plan-step-share-folders = Предоставьте доступ к каждой папке верхнего уровня только для чтения.
plan-step-unraid-mount = Открыть каждый диск с данными только для чтения
plan-step-unraid-merge = Объедините каждую папку на дисках в одно представление
plan-step-lvm-activate = Откройте группу томов и сделайте каждый том доступным только для чтения.
plan-step-lvm-mount = Открыть файловые системы каждого тома только для чтения; Диски виртуальных машин через циклическое устройство только для чтения.
plan-step-parity-untouched = Оставьте диски четности нетронутыми
plan-step-unshare = Прекратить делиться своими папками
plan-step-unmount = Закройте диски; в них ничего не меняется
plan-step-array-mount = Открывать каждый диск с данными для чтения и записи при каждом запуске.
plan-step-array-merge = Объедините диски в один пул; новые файлы попадают на диск с наибольшим количеством свободного места
plan-step-array-shares = Поделитесь каждой папкой верхнего уровня
plan-step-parity-erase = Стереть старый диск четности
plan-step-parity-format = Отформатируйте его для проверки четности SnapRAID.
plan-step-parity-config = Защитите с его помощью каждый диск с данными
plan-step-parity-sync = Вычисляйте четность сейчас, а затем снова каждую ночь
plan-step-replace-zfs = Добавьте новый диск вместо старого
plan-step-replace-resilver = Скопируйте на него данные с других дисков. Пока это не завершится, у пула нет второй копии, поэтому оставьте остальные диски подключенными.
plan-step-replace-btrfs = Скопируйте данные на новый диск с другого.
plan-step-replace-balance = Убедитесь, что все снова отражено
plan-step-replace-format = Отформатируйте новый диск вместо старого.
plan-step-replace-rebuild = Восстановить файлы с четностью
plan-step-replace-check = Проверьте восстановленные файлы на четность
plan-step-replace-sync = Обновить четность
plan-adopts = Запись на эти диски приводит к устареванию четности Unraid. Массив не имеет четности, пока вы не настроите его здесь. Диски могут вернуться в Unraid позже, но Unraid затем должен восстановить свою четность.
plan-writes-nothing = На эти диски ничего не записывается. Вы можете вернуть их в систему, из которой они пришли, в любое время.
plan-keeps-files = Файлы остаются там, где они есть; уходит только доля.
plan-capacity = Полезная площадь
plan-path = Расположение
plan-disks = { $count ->
    [one]1 диск
   *[other]{ $count } диски
}
plan-untouched = { $count ->
    [one]Оставлено нетронутым
   *[other]Оставлено нетронутым ({ $count })
}
plan-commands = Команды

## Disks

disks-page-title = Диски
disks-page-description = Каждый диск на сервере и что на нем находится. Диск со старыми данными записывается только тогда, когда вы его стираете.
disks-unused-title = Готов к бассейну
disks-unused-description = Пустые диски, готовые к новому пулу.
disks-in-use-title = В использовании
disks-foreign-title = Не используется, со старыми данными
disks-foreign-description = Импортируйте пул или диск, чтобы открыть его файлы только для чтения, или сотрите диск, чтобы использовать его в пуле. Здесь ничего не написано, если вы не сотрите это.
disk-identity-shared = Его идентификатор не уникален (второе пространство имен или путь), поэтому его нельзя удалить или использовать в пуле.
disk-line = { $device } · { $size } · { $transport }
disk-unnamed = Безымянный диск
disk-erase = Очистить диск…
disk-erase-why = Стереть этот диск
disk-erase-hint = Он все еще хранит старые данные. При стирании удаляются таблица разделов и подписи файловой системы, поэтому диск можно использовать повторно.
disk-erase-title = Удалить { $disk }?
disk-erase-confirm = Очистить диск
disk-erase-done = { $disk } удален
role-empty = Неиспользованный
role-system = Система
role-pool = Пул { $pool }
role-zfs = Пул ZFS { $pool }
role-unraid-data = Необработанные данные · { $filesystem }
role-unraid-data-encrypted = Необработанные данные · зашифрованные { $filesystem }
role-unraid-data-locked = Необработанные данные · зашифрованные
role-unraid-parity = Нерейдовый паритет
role-unraid-flash = Нерейдовая вспышка
role-proxmox = Проксмокс LVM
role-plain = { $filesystem }
role-plain-labelled = { $filesystem } “{ $label }”
role-unknown = Неизвестно
role-in-use = В использовании
role-note-zfs-host = Последний раз использовал { $host }

## Pools

pools-title = Бассейны
pools-description = Классические пулы объединяют диски, используя один макет. Сохраняйте отдельные резервные копии ваших файлов.
pools-new = Новый бассейн
pools-none = Бассейнов пока нет
pools-none-hint = { $count ->
    [one]1 неиспользуемый диск готов к пулу.
   *[other]{ $count } неиспользуемые диски готовы к объединению в пул.
}
pools-none-no-disks = Добавьте пустой диск или удалите диск со старыми данными в разделе «Диски», чтобы создать пул.
pool-summary = { $kind } · { $layout } ·{ $disks ->
    [one]1 диск
   *[other]{ $disks } диски
}
pool-usage = { $used } из { $size } использовано
pool-name = Имя
pool-filesystem = Файловая система
pool-layout = Макет
pool-disks = { $count ->
    [one]Диск
   *[other]Диски (минимум { $count })
}
pool-create-confirm = { $count ->
    [one]Стереть 1 диск и создать
   *[other]Сотрите диски { $count } и создайте
}
pool-created = Пул { $name } создан.
pool-review-title = { $count ->
    [one]Стереть 1 диск и создать «{ $name }»?
   *[other]Стереть диски { $count } и создать «{ $name }»?
}
kind-zfs = ZFS
kind-btrfs = btrfs
kind-array = Принятый массив
layout-independent = Нет паритета
layout-snapraid = SnapRAID четность
array-no-parity = Нет паритета
array-no-parity-hint = При выходе из строя диска файлы на нем теряются. Старый диск четности не используется.
array-unprotected = незащищенный
array-parity-setup = Установить паритет…
array-parity-snapraid = Защищено четностью SnapRAID
array-parity-synced = Последнее обновление четности { $when }
array-parity-not-synced = Паритет еще не рассчитан
array-parity-title = Установите четность для { $name }
array-parity-intro = SnapRAID сохраняет четность на старом диске четности и обновляет его каждую ночь. Если один диск выйдет из строя, он сможет восстановить файлы в том виде, в каком они были при последнем обновлении; изменения, произошедшие с тех пор, не защищены. Паритет Unraid на этом диске стирается.
array-parity-review = Очистить диск четности и настроить SnapRAID?
array-parity-confirm = Стереть и настроить четность
array-parity-done = { $name } защищен четностью SnapRAID.
pool-locked = Зашифрованные диски заблокированы
pool-locked-hint = Диски блокируются при каждом перезапуске. Пока вы их не разблокируете, файлы, общие ресурсы и запланированные проверки на { $name } будут недоступны.
pool-unlock = Разблокировать…
pool-unlock-title = Разблокировать { $name }
pool-unlock-body = Введите парольную фразу, которую вы используете для запуска массива в Unraid. Он не сохраняется.
pool-unlock-confirm = Разблокировать
pool-disk-missing-title = Отсутствует диск · { $serial }
pool-disk-missing = Отсутствует: не подключен или не обнаружен.
pool-disk-risk = У { $name } нет второй копии, пока она не будет заменена.
pool-disk-risk-array = Файлы { $name } недоступны до тех пор, пока они не будут заменены; его файлы восстанавливаются с учетом четности.
pool-size-locked = Размер указан после разблокировки
pool-checks = Чеки
import-adopt-incomplete-title = Здесь находятся не все диски массива
pool-replace = Заменять…
pool-replace-title = Замените диск в { $name }
pool-replace-intro = { $old } будет заменен. Пул копирует свои данные на новый диск с других дисков.
pool-replace-intro-array = { $old } будет заменен. Его файлы перестраиваются на новый диск с четности.
pool-replace-with = Заменить на
pool-replace-no-disk = Подключите пустой диск не меньшего размера, чем тот, который он заменяет.
pool-replace-review = Стереть новый диск и заменить?
pool-replace-confirm = Стереть и заменить
pool-replaced = Диск в { $name } заменен.
pool-degraded-unprotected = Диск отсутствует
pool-degraded-unprotected-hint = В этом пуле нет копий или четности, поэтому диск невозможно перестроить. Переподключите его, чтобы получить доступ к его файлам.
check-scrub = Скраб
check-sync = Обновление четности
check-schedule = { $check } расписание
check-schedule-daily = Ежедневно
check-schedule-weekly = Еженедельно
check-schedule-monthly = Ежемесячно
check-schedule-off = Выкл.
check-schedule-saved = Расписание сохранено.
check-now = Проверьте сейчас
check-started = Началось. Он продолжает работать в фоновом режиме.
check-running = Бег…
check-never = Еще не запущен
check-next = следующий { $when }
check-due-now = срок погашения сейчас
check-due-days = in { $days ->
    [one]1 день
   *[other]{ $days } дней
}
check-last-ok = Последний запуск { $when }: проблем нет.
check-last-repaired = Последний запуск { $when }: поврежденные данные восстановлены.
check-last-failed = Последний запуск { $when }: не удалось
check-failed = Ошибка
check-repaired = Отремонтировано
layout-single = Один диск
layout-mirror = Зеркало
layout-raidz1 = RAIDZ1
layout-raidz2 = RAIDZ2
layout-single-hint = Никакой избыточности: при выходе диска из строя его файлы теряются.
layout-mirror-hint = На каждом диске хранится полная копия. Выдерживает сбой всех дисков, кроме одного.
layout-raidz1-hint = Четность одного диска. Выживает при выходе из строя одного диска.
layout-raidz2-hint = Четность двух дисков. Выдерживает сбой двух дисков.
health-pool-online = Здоровый
health-pool-degraded = Деградированный
health-pool-faulted = Неисправен
health-pool-unavailable = Недоступно
health-pool-locked = Заблокировано
dataset-new = Новый набор данных
dataset-new-in = Новый набор данных в { $pool }
dataset-name = Имя
dataset-hint = Набор данных — это папка с собственными снимками, например медиафайлами или фотографиями.
dataset-create-confirm = Создать
dataset-created = Набор данных { $name } создан.

## Shares

shares-title = Акции
shares-description = Папки, которые люди открывают со своих компьютеров по адресу \\{ $server }. Люди входят в систему под своей учетной записью сервера, если общий ресурс не открыт для кого-либо. Общие ресурсы, отмеченные NFS, также можно открыть с перечисленных вами компьютеров.
shares-new = Новая акция
shares-none = Пока ничего не опубликовано
shares-none-hint = Поделитесь набором данных, чтобы люди могли открыть его со своих компьютеров.
shares-none-no-datasets = Сначала создайте пул и набор данных.
share-name = Имя
share-name-hint = Имя, которое люди видят в сети.
share-dataset = Набор данных
share-access = Кто может открыть его
share-access-for = Доступ для { $user }
access-none = Нет доступа
access-read = Читать
access-write = Читай и пиши
share-nobody = Пока никто
share-anyone = Любой в сети
share-anyone-badge = Любой
share-anyone-summary-read = любой может просмотреть
share-anyone-summary-write = любой может редактировать
share-anyone-warning-read = Любой в вашей сети может открывать и копировать эти файлы без пароля. Некоторые компьютеры Windows отказываются от общих ресурсов без пароля; пароль общего доступа все еще работает там.
share-anyone-warning-write = Любой в вашей сети может изменить или удалить эти файлы без пароля, включая телефон посетителя. Снимки позволяют вернуть файлы.
plan-guest-read = Любой в вашей сети может прочитать этот общий ресурс без пароля.
plan-guest-write = Любой пользователь вашей сети может изменять и удалять файлы в этом общем ресурсе без пароля.
share-access-summary-read = { $user } может просматривать
share-access-summary-write = { $user } может редактировать
share-read-only = Только чтение
share-edit = Поделиться { $name }
share-save = Сохранить
share-saved = Поделиться { $name } сохранено
share-remove = Прекратить делиться
share-remove-title = Прекратить делиться { $name }?
share-removed = { $name } больше не доступен для общего доступа
share-tm = Используйте для резервных копий Time Machine.
share-tm-badge = Машина времени
share-tm-no-writer = Дайте хотя бы одному человеку чтение и запись, чтобы он мог выполнить резервное копирование.
share-tm-hint = Компьютеры Mac в вашей сети найдут эту общую папку в настройках Time Machine. Люди, которые могут редактировать этот общий ресурс, могут создавать в нем резервные копии и видеть резервные копии друг друга, поэтому включите шифрование резервных копий на каждом Mac.
share-tm-limit = Место для всех резервных копий (GB)
share-tm-limit-hint = Оставьте пустым, чтобы использовать всю долю. Time Machine удаляет старые резервные копии, когда они заполняются.
share-tm-limit-invalid = Используйте целое число не менее 10 или оставьте поле пустым.
share-nfs = Также поделитесь через NFS
share-nfs-badge = NFS
share-nfs-summary = NFS: { $clients }
share-nfs-clients = Компьютеры, которые могут его установить
share-nfs-clients-hint = Один или несколько адресов, разделенных пробелами. 192.168.1.0/24 означает каждое устройство от 192.168.1.1 до 192.168.1.254.
share-nfs-clients-invalid = Используйте адреса или сети, например 192.168.1.20 или 192.168.1.0/24. Совместное использование с каждым адресом в Интернете запрещено.
share-nfs-read-only = Только чтение через NFS
share-nfs-warning = NFS не имеет паролей и игнорирует людей, перечисленных выше. Каждое устройство по этим адресам, включая гостей вашего Wi-Fi, может открывать общий ресурс и изменять его файлы, если не включен параметр «Только чтение через NFS». Файлы, записанные на NFS, принадлежат общей группе, а не человеку.
share-nfs-mount = На компьютере Linux смонтируйте его с помощью:
## Snapshots

snapshots-title = Снимки
snapshots-description = В моментальных снимках сохраняются более ранние версии набора данных, поэтому удаленные или измененные файлы можно вернуть обратно.
snapshots-dataset = Набор данных
snapshots-no-datasets = Создайте набор данных, чтобы сделать его снимки.
snapshots-schedule = Расписание
snapshots-schedule-hint = Принимается автоматически в местные часы и дни сервера; самые старые удаляются, если их больше, чем вы сохраняете.
snapshots-schedule-for = Снимки { $dataset }
snapshots-change = Изменять
snapshots-off = Нет автоматических снимков
snapshots-keep-hint = Сколько каждого держать. 0 отключает этот тип и удаляет автоматические снимки.
snapshots-save = Сохранить
snapshots-saved = Расписание сохранено.
snapshots-list = { $count ->
    [one]1 снимок
   *[other]{ $count } снимки
}
snapshots-none = Снимков пока нет
snapshots-latest = Показаны последние { $count }
snapshots-unavailable = Снимки недоступны
keep-hourly = { $count } ежечасно
keep-daily = { $count } ежедневно
keep-weekly = { $count } еженедельно
keep-monthly = { $count } ежемесячно
kind-label-hourly = Ежечасно
kind-label-daily = Ежедневно
kind-label-weekly = Еженедельно
kind-label-monthly = Ежемесячно
snapshot-manual = Руководство
snapshot-take = Сделать снимок
snapshot-take-confirm = Сделать снимок
snapshot-name = Имя
snapshot-name-hint = Например, перед очисткой. Созданные вручную снимки никогда не удаляются автоматически.
snapshot-taken = Снимок { $name } сделан

## Import

import-title = Импортировать диски
import-description = Диски от Unraid, TrueNAS или Proxmox. Импорт только для чтения ничего не меняет в них, поэтому вы можете в любой момент вернуть их в старую систему. Также можно использовать массив Unraid, поэтому вы можете писать в него здесь.
import-none = Ничего импортировать
import-none-hint = Подключите диски другой системы и они появятся здесь.
import-unraid-found = Необработанный массив { $name }
import-lvm-found = Хранилище Proxmox { $name } (LVM)
import-zfs-found = Пул ZFS { $name }
import-counts = { $data ->
    [one]1 диск с данными
   *[other]{ $data } диски с данными
}{ $missing ->
    [0] {""}
   *[other]{" ("}{ $missing } отсутствует{")"}
}{ $untouched ->
    [0] {""}
    [one]{" · 1 диск четности"}
   *[other]{" · "}{ $untouched } диски четности
}{ $gone ->
    [0] {""}
    [one]{" · 1 диск четности (не подключен)"}
   *[other]{" · "}{ $gone } диски четности (не подключены)
}
import-untouched = Оставлено нетронутым
import-read-only = Только чтение
import-shared-as = Общий доступ только для чтения как { $shares }
import-show = Импортировать только для чтения
import-show-title = Импортировать { $name } только для чтения?
import-shown = { $name } импортирован только для чтения
import-release = Прекратить импорт
import-release-title = Прекратить импортировать { $name }?
import-released = { $name } больше не импортируется
import-note-last-used-by = Последний раз использовал { $value }
import-note-parity-untouched = Импорт только для чтения оставляет диск четности нетронутым, поэтому массив остается действительным для Unraid.
import-note-flash-shares = На флэш-накопителе указаны общие ресурсы { $value }.
import-note-incomplete = Не все диски пула подключены.
import-note-pool-state = ZFS сообщает о пуле как { $value }.
import-note-unsupported-features = Пул использует функции ZFS, которые этот сервер еще не поддерживает.
import-note-name-taken = На этом сервере уже есть пул с именем { $value }.
import-note-zfs-status = { $value }
import-note-lvm-volumes = Каждый том становится отдельным общим ресурсом, доступным только для чтения: root — это сама система Proxmox, и он есть по одному на каждую виртуальную машину или диск контейнера. Число в vm-101 — это ID виртуальной машины в Proxmox; part2 — это его второй раздел.
import-note-system-pool = Это собственный системный диск TrueNAS, а не ваши файлы. Ваши файлы находятся в других пулах, поэтому вам обычно не нужно импортировать этот.
import-note-missing-disks = Отсутствует в массиве: { $value }.
import-adopt = Принять чтение-запись…
import-adopt-title = Принять { $name } для чтения и записи
import-adopt-intro = В отличие от импорта только для чтения, этот сервер записывает данные в массив: его диски с данными становятся одним пулом, а каждая папка верхнего уровня становится общим ресурсом. Файлы остаются там, где они есть. Паритета нет, пока вы его не настроите.
import-adopt-unwell = { $disks }{ $count ->
    [one]сообщает об ошибках.
   *[other]сообщают об ошибках.
}Без четности неисправный диск теряет файлы на нем. Сначала скопируйте их в другое место или установите паритет сразу после принятия.
import-adopt-review = Принять массив как { $name }?
import-adopt-confirm = Усыновить
import-adopted = Теперь массив представляет собой пул { $name }.
import-missing = Отсутствующий
import-not-connected = Не подключено
import-dataset-locked = Зашифровано · заблокировано. Его файлы не отображаются, пока вы его не разблокируете.
import-dataset-locked-children = Зашифровано · заблокировано. Его файлы и{ $children ->
    [one]набор данных внутри
   *[other]{ $children } наборы данных внутри
}не отображаются, пока вы его не разблокируете.
import-dataset-unlock = Разблокировать…
import-dataset-unlock-title = Разблокировать { $name }
import-dataset-unlock-passphrase = Введите парольную фразу, которую вы установили для этого набора данных. Его файлы становятся общими ресурсами только для чтения; на дисках ничего не меняется. Парольная фраза не сохраняется, поэтому вам придется ввести ее снова после перезагрузки сервера.
import-dataset-unlock-key = В этом наборе данных используется сгенерированный ключ. Выберите файл ключа, который вы экспортировали из TrueNAS (Наборы данных > Экспортировать ключ), или вставьте ключ (64 символа, 0–9 и a–f). Его файлы становятся общими ресурсами только для чтения; на дисках ничего не меняется. Ключ не сохраняется, поэтому вам придется ввести его снова после перезагрузки сервера.
unlock-key = Ключ
unlock-key-file = Выберите ключевой файл…
unlock-key-file-wrong = В этом файле нет ключа для { $name }.
unlock-key-file-unreadable = Этот файл не является ключевым файлом TrueNAS.
unlock-key-file-chosen = От { $name }
unlock-key-hint = 64 символа, 0–9 и a–f.
unlock-dataset-passphrase-hint = С учетом регистра, не менее 8 символов.
import-system-badge = Система TrueNAS
import-missing-parity = Диск четности, не подключен. Импорт или усыновление в этом не нуждаются.
import-unusable = Непригоден для использования
import-missing-missing = Назван в конфигурации массива, но не подключен.
import-missing-zfs = Содержит ZFS, которую не может использовать принятый массив.
import-missing-reiserfs = Содержит ReiserFS, которую этот сервер не может прочитать.
import-missing-unrecognised = Его содержимое не распознается{ $detail ->
    [none] .
   *[other]: { $detail }.
}
import-adopt-incomplete = Для каждого диска необходимо указать имена конфигурации массива. Подключите недостающие диски или импортируйте файлы только для чтения, чтобы увидеть файлы на остальных.
import-encrypted = Зашифрованные диски
import-encrypted-hint = Заблокировано. Вам будет предложено ввести парольную фразу Unraid.
import-unlocked-read-only = Разблокировано только для чтения
import-unlocked-read-write = Разблокировано для усыновления
import-lock = Заблокировать
import-locked = Диски снова заблокированы
import-unlock = Разблокировать
import-unlock-title = Разблокировать { $name }
import-unlock-import = Введите парольную фразу, которую вы используете для запуска массива в Unraid. Диски открываются только для чтения; ничего на них не меняется. Парольная фраза не сохраняется. Ключевые файлы пока не поддерживаются.
import-unlock-adopt = Введите парольную фразу, которую вы используете для запуска массива в Unraid. Диски открыты для чтения и записи для принятия. Парольная фраза не сохраняется, поэтому вам придется вводить ее снова после каждого перезапуска. Ключевые файлы пока не поддерживаются.
unlock-passphrase = Парольная фраза
unlock-passphrase-hint = С учетом регистра, точно так же, как вы вводите его в Unraid.
plan-missing-disks = { $count ->
    [one]{ $disks } отсутствует или непригоден для использования, поэтому его файлы не появятся.
   *[other]{ $disks } отсутствуют или непригодны для использования, поэтому их файлы не появятся.
}

## Users

users-title = Пользователи
users-description = Ваша учетная запись и все, кто может использовать этот сервер.
users-everyone = Каждый
users-add = Новый пользователь
user-name = Имя
user-role = Роль
user-password = Пароль
user-password-hint = Минимум 12 символов
user-password-title = Установить пароль для { $name }
user-password-save = Установить пароль
user-password-set = Пароль для { $name } установлен
user-remove = Удалить
user-remove-title = Удалить { $name }?
user-remove-body = Они больше не смогут входить в систему или открывать общие ресурсы. Их файлы остаются.
user-added = { $name } добавлено
user-removed = { $name } удален
user-you = Ты
role-admin = Администратор
role-member = Член
snapshot-auto-hourly = Почасовой снимок
snapshot-auto-daily = Ежедневный снимок
snapshot-auto-weekly = Еженедельный снимок
snapshot-auto-monthly = Ежемесячный снимок

## Account and share passwords

nav-account = Учётная запись
account-title = Учётная запись
account-description = Ваш вход в систему, двухэтапный вход и общий пароль.
account-shares-title = Акции
account-yours = Ваш аккаунт
account-signed-in = Вошёл в систему сейчас
account-password-hint = Для входа в эту панель управления
account-password-title = Измените пароль для входа
account-password-current = Текущий пароль
account-password-new = Новый пароль
account-password-sessions = Вы остаетесь в системе здесь. Все остальные браузеры и устройства, вошедшие в систему под вашим именем, выходят из системы.
account-password-changed = Пароль для входа изменен
account-totp = Двухэтапный вход
account-totp-hint = При входе также запрашивается код из приложения аутентификации на вашем телефоне.
account-totp-on-badge = Вкл.
account-totp-off-badge = Выкл.
account-totp-short = Двухэтапный вход
account-totp-turn-on = Включать
account-totp-turn-off = Выключать
account-totp-on-title = Включите двухэтапный вход
account-totp-scan = Отсканируйте этот код с помощью приложения для аутентификации, затем введите отображаемый шестизначный код.
account-totp-qr = QR code для вашего приложения для аутентификации
account-totp-manual = Или введите этот ключ в приложение:
account-totp-codes-title = Сохраните коды восстановления
account-totp-codes-body = Каждый код позволяет войти в систему один раз, если вы потеряете свой телефон. Сохраните их где-нибудь в безопасном месте: они показываются только сейчас.
account-totp-codes-saved = я их спас
account-totp-off-title = Отключить двухэтапный вход?
account-totp-off-body = Введите код из приложения для аутентификации. Затем для входа в систему запрашивается только ваш пароль.
account-totp-off-done = Двухэтапный вход отключен
share-password = Пароль общей папки
share-password-why = Для общих ресурсов используется отдельный пароль, поскольку общий доступ к файлам хранит его менее безопасно, чем пароль для входа.
share-password-none = Не установлено · невозможно открыть акции
share-password-none-short = Нет пароля для общего доступа
share-password-set = Установить · открывает общие ресурсы, к которым у них есть доступ
share-password-set-self = Установите · для акций, которые вы можете открыть
share-password-generate = Генерировать
share-password-choose = Выбирать…
share-password-choose-title = Выберите пароль для общего доступа
share-password-save = Сохранить
share-password-turn-off = Выключать
share-password-generated-title = Новый пароль общего доступа
share-password-generated-body = Используйте этот пароль с именем { $name }, когда ваш компьютер запрашивает вход в общий ресурс. Это показано только сейчас.
share-password-copy = Копировать
share-password-copied = Скопировано
share-password-copy-failed = Копирование здесь недоступно; вместо этого выберите пароль.
share-password-done = Готово
share-password-saved = Пароль доступа сохранен.
share-password-removed = Общий доступ отключен
share-password-failed = Пароль общего доступа не был изменен

## Settings and time zone

nav-settings = Настройки
settings-title = Настройки
settings-description = Настройки для всего сервера.
settings-unavailable = Настройки недоступны
settings-time-zone = Часовой пояс
settings-time-zone-hint = Ежедневные, еженедельные и ежемесячные снимки соответствуют дням этой зоны, включая изменения в летнее время.
settings-time-zone-saved = Часовой пояс установлен на { $zone }.
settings-time-zone-failed = Часовой пояс не менялся
setup-time-zone = Часовой пояс
setup-time-zone-hint = Расписания снимков соответствуют дням этой зоны. Вы можете изменить его позже в настройках.

## Apps

nav-apps = Приложения
apps-title = Приложения
apps-description = Приложения проверены для сервера enzimOS и установлены вместе с ним. Каждый из них работает отдельно, и перед установкой отображаются только объем хранилища и доступ.
apps-store = Магазин
apps-installed = { $count ->
    [0]Установлено
   *[other]Установлено ({ $count })
}
apps-search = Поиск приложений
apps-no-match = Ни одно приложение не соответствует
apps-catalogue-problem = Каталог не удалось обновить; показываю последний
apps-need-pool = Сначала создайте пул
apps-need-pool-hint = Каждое приложение хранит свои данные в собственном наборе данных в пуле, поэтому перед обновлением можно сделать снимок.
apps-badge-installed = Установлено
apps-badge-ai = Использует AI
apps-badge-gpu-required = Требуется GPU
apps-none-installed = Приложений пока нет
apps-none-installed-hint = Установите из магазина.
apps-update-available = { $version } доступен
apps-status-running = Работает
apps-status-starting = Начало
apps-status-unhealthy = Не отвечает
apps-status-stopped = Остановлено
apps-open = Открыть
apps-version-licence = Версия { $version } · { $licence }
apps-it-may = Что он может сделать
apps-homepage = Сайт проекта
apps-manual-migrations = Обновления этого приложения могут изменить его базу данных, поэтому они никогда не устанавливаются автоматически. Его данные сначала записываются.
apps-install = Установить
apps-install-title = Установите { $name }
apps-install-review = Установить { $name }?
apps-installed-toast = { $name } установлен
apps-pool = Пул для своих данных
apps-pool-hint = Здесь создается собственный набор данных приложения, и его снимок сохраняется перед каждым обновлением.
apps-share-rw = Приложение может читать и изменять файлы в этом общем ресурсе.
apps-share-ro = Приложение может только читать этот общий ресурс.
apps-share-read-only = { $name } (только чтение)
apps-share-missing = Сначала создайте общий ресурс для «{ $label }».
apps-restore-queued = Переустановка после восстановления настроек
apps-restore-failed = { $reason }
apps-restore-why-download = Не удалось загрузить или запустить
apps-restore-why-pool = Его данные не находятся в восстановленном пуле.
apps-restore-why-policy = Он больше не соответствует правилам магазина.
apps-restore-why-gone = Его больше нет в магазине
apps-restore-why-port = Его веб-порт занят
apps-restore-why-gpu = Ему нужен GPU, которого нет на этом сервере.
apps-restore-why-other = Что-то пошло не так
apps-restore-kept = Восстановление не удалило данные вашего приложения.
apps-restore-kept-pool = Подключитесь и импортируйте пул, в котором хранятся данные этого приложения, а затем повторите попытку.
apps-restore-section = Из резервной копии настроек
apps-restore-retry-ask = Попробуйте еще раз…
apps-restore-failed-title = { $name } не удалось установить снова.
apps-restore-failed-because = { $reason }.
apps-restore-details = Подробности
apps-restore-retry = Повторить попытку
apps-restore-retry-title = Установить { $name } еще раз?
apps-restore-retry-done = { $name } установлен снова
apps-badge-restoring = Установка
apps-badge-restore-failed = Не удалось установить
apps-gpu = Используйте GPU
apps-gpu-hint = Ускоренная обработка видео и фотографий.
apps-gpu-none = На этом сервере нет GPU, которое может использовать приложение.
apps-coral = Используйте коралловый ТПУ
apps-coral-hint = Обнаружение аппаратных объектов через подключенный Coral USB или PCIe TPU.
apps-coral-none = К этому серверу не подключен Coral TPU.
apps-macvlan-address = Дополнительный выделенный IP-адрес LAN (enzimos-lan macvlan)
apps-macvlan-hint = Оставьте пустым для режима изолированного моста. Ввод зарезервированного адреса IPv4 предоставляет доступ ко всем прослушивателям контейнеров непосредственно на вашем LAN без подключения к сети хоста.
apps-manage-meta = Версия { $version } · данные в { $dataset }
apps-update = Обновление
apps-update-to = Обновление до { $version }
apps-update-expands = В новой версии также будет разрешено:
apps-update-snapshot = Сначала создаются снимки его данных; если новая версия не запускается, возвращается старая со своими данными.
apps-update-title = Обновить { $name }?
apps-updated = { $name } обновлен
apps-start = Запустить
apps-stop = Остановить
apps-restart = Перезапустить
apps-start-title = Запустить { $name }?
apps-stop-title = Остановить { $name }?
apps-restart-title = Перезапустить { $name }?
apps-start-done = { $name } запущен
apps-stop-done = { $name } остановлен
apps-restart-done = { $name } перезапущен
apps-categories = Категории
apps-category-all = Все
apps-category-ai = AI
apps-category-backup = Резервная копия
apps-category-development = Разработка
apps-category-documents = Документы
apps-category-files = Файлы
apps-category-home = Умный дом
apps-category-media = СМИ
apps-category-monitoring = Мониторинг
apps-category-music = Музыка
apps-category-network = Сеть
apps-category-passwords = Пароли
apps-category-photos = Фотографии
apps-category-productivity = Продуктивность
apps-category-security = Безопасность
apps-screenshots = Скриншоты
apps-screenshot-n = { $name } скриншот { $n }
apps-screenshot-previous = Назад
apps-screenshot-next = Далее
apps-settings = Настройки
apps-settings-title = { $name } настройки
apps-settings-hint = Выберите акции, которые он использует. Его собственные данные остаются в { $dataset }.
apps-settings-none = В этом приложении нет настроек, которые можно изменить.
apps-settings-confirm = Сохранить и перезапустить
apps-settings-done = { $name } перезапущен с новыми настройками.
step-app-configure = Сохраняем настройки…
plan-step-app-configure = Сохраните новые настройки
plan-app-changes = Изменения
plan-app-share-change = { $label }: { $from } → { $to }
plan-app-gpu-on = Используйте GPU
plan-app-gpu-off = Прекратите использовать GPU
apps-logs = Журналы
apps-version = Версия { $version }
apps-licence = Лицензия: { $licence }
apps-manage = Управлять
capability-net-bind-service = Используйте стандартные сетевые порты
capability-net-admin = Изменить настройки сети
capability-net-raw = Отправлять необработанный сетевой трафик
capability-net-broadcast = Отправляйте трансляции по сети
capability-sys-admin = Администрирование системы
capability-chown = Изменить владельца файлов
capability-dac-override = Откройте любой файл, к которому он может добраться
capability-fowner = Изменение разрешений любого файла
capability-setuid = Переключиться на другого пользователя
capability-setgid = Перейти в другую группу
capability-sys-nice = Запуск с более высоким приоритетом
capability-kill = Остановить другие процессы
apps-logs-title = { $name } журналы
apps-logs-empty = Пока ничего не зарегистрировано.
apps-remove = Удалить
apps-remove-title = Удалить { $name }?
apps-removed = { $name } удален
apps-keep-data = Храните свои данные
apps-keep-data-hint = { $dataset } останется, поэтому его можно будет использовать при переустановке.
permission-storage-share-ro = Прочтите выбранную вами долю для «{ $label }»
permission-storage-share-rw = Прочтите и измените выбранную вами долю для «{ $label }».
permission-storage-data-rw = Храните «{ $label }» в собственном наборе данных.
permission-storage-data-ro = Прочтите «{ $label }»
permission-gpu-optional = Используйте GPU, если вы позволяете это
permission-gpu-required = Используйте GPU
permission-coral-optional = Используйте подключенный Coral USB/PCIe TPU, если вы это позволяете.
permission-coral-required = Используйте подключенный Coral USB/PCIe TPU.
permission-host-network = Используйте сеть сервера напрямую для поиска устройств.
permission-macvlan = Дополнительный выделенный адрес LAN на Enzimos-LAN (macvlan) для обнаружения локальных устройств без подключения к сети хоста.
permission-lan-ports = Быть обнаруженным устройствами в вашей домашней сети (порты { $ports })
permission-capabilities = Используйте следующие системные привилегии: { $capabilities }
permission-ai = Используйте AI сервера
plan-app-version = Версия
plan-app-web = Веб-адрес
plan-app-share-ro = Прочитайте общий ресурс { $share } как «{ $label }».
plan-app-share-rw = Прочитайте и измените общий ресурс { $share } на «{ $label }».
plan-app-data = Сохраните «{ $label }» в отдельном наборе данных { $dataset }.
plan-app-images = { $count ->
    [one]Изображение
   *[other]Изображения ({ $count })
}
plan-app-host-network = Он использует сеть сервера напрямую. Причина проверки: { $reason }
plan-app-expansions = В новой версии также будет разрешено:
plan-app-migrations = Это обновление может изменить базу данных приложения. Его данные сначала записываются.
plan-app-delete-data = Его данные в { $dataset } удаляются вместе со снимками.
plan-app-keep-data = Его данные в { $dataset } сохраняются.
plan-step-app-dataset = Создайте свой набор данных
plan-step-app-pull = Загрузите это
plan-step-app-start = Начни это
plan-step-app-health = Проверьте, что оно запускается
plan-step-app-snapshot = Снимок его данных
plan-step-app-rollback-on-failure = Если он не отвечает, вернитесь к текущей версии и ее данным.
plan-step-app-stop = Прекрати это
plan-step-app-keep-data = Храните свои данные
plan-step-app-delete-data = Удалить его данные
step-checking = Проверка…
step-app-dataset = Создание набора данных…
step-app-pull = Загрузка…
step-app-start = Начало…
step-app-health = Жду ответа…
step-app-snapshot = Снимок его данных…
step-app-rollback = Он не ответил; возвращаюсь…
step-app-stop = Остановка…
step-app-delete-data = Удаление его данных…
share-password-none-self = Не установлено · нельзя открывать акции
share-password-change = Изменять…
share-password-change-title = Изменить пароль общего доступа
share-password-change-body = Компьютерам, на которых сохранился текущий пароль общего ресурса, потребуется новый.
share-password-off-title = Отключить общий доступ для { $name }?
share-password-off-body = Компьютеры, использующие текущий пароль общего ресурса, больше не смогут открывать общие ресурсы.
user-sign-in-password = Пароль для входа
user-sign-in-password-hint = Для приборной панели. Завершает каждый сеанс этой учетной записи.
user-change = Изменять…
apps-badge-update = Доступно обновление
apps-update-allow = Разрешить и обновить
apps-create-pool = Создать пул
plan-app-allowed = Будет разрешено
expansion-storage = Использовать новое хранилище «{ $key }»
expansion-storage-access = Измените то, что он может делать, с помощью «{ $key }»

## Devices and pairing
nav-devices = Устройства
devices-title = Устройства
devices-description = Компьютеры в паре с { $server }. Подключите компьютер на странице «Настройки» > «Серверы».
devices-unavailable = Устройства недоступны
devices-list-title = Сопряженные устройства
devices-none = Нет сопряженных компьютеров
devices-none-hint = На компьютере enzimOS откройте «Настройки» > «Серверы» и выберите { $server }.
devices-backups-title = Резервные копии
devices-backups-kept = Резервные копии хранятся в { $dataset }.
devices-backups-kept-hint = Резервные копии каждого компьютера шифруются на компьютере. Сервер хранит их ежедневные снимки в течение двух недель.
devices-backups-none = Резервное копирование на сопряженных компьютерах пока невозможно выполнить.
devices-backups-none-hint = Выберите пул, в котором будут храниться зашифрованные резервные копии.
devices-backups-no-pool = Сначала создайте пул; резервные копии хранятся на одном.
devices-backups-set-up = Выбрать бассейн…
devices-backups-set-up-title = Храните резервные копии в пуле
devices-backups-set-up-body = Сопряженные компьютеры выполняют резервное копирование нового набора данных в этом пуле. Их резервные копии зашифрованы на каждом компьютере, поэтому сервер не может их прочитать.
devices-backups-pool = Пул
devices-backups-set-up-confirm = Настройка резервного копирования
devices-backups-ready = Сопряженные компьютеры теперь могут выполнять резервное копирование
device-feature-backups = Резервные копии
device-feature-ai = AI
device-feature-files = Файлы
device-feature-notifications = Уведомления
device-seen = видел { $when }
device-paired = в паре { $when }
device-backups = Резервные копии используют { $used }
device-backups-of = Резервные копии используют { $used } из { $quota }.
device-ai-today = { $count ->
    [one]1 запрос AI сегодня
   *[other]{ $count } AI запрашивает сегодня
}
device-cleanup = Разрешить очистку
device-cleanup-until = Возможно удаление старых резервных копий до { $time }.
device-cleanup-stop = Остановить очистку
device-cleanup-allowed = { $name } может удалить старые резервные копии за час
device-cleanup-failed = Уборка не разрешена
device-quota = Резервное пространство…
device-quota-title = Резервное пространство для { $name }
device-quota-label = Больше всего места в GB
device-quota-hint = Оставьте пустым, если не указано иное, кроме свободного места в пуле.
device-quota-invalid = Введите целое число гигабайт
device-quota-save = Сохранить
device-quota-failed = Резервное пространство не было изменено
device-remove = Удалять…
device-remove-title = Удалить { $name }?
device-remove-body = Он больше не может достичь { $server }. Чтобы снова использовать сервер, подключите его еще раз.
device-remove-backups = Его резервные копии остаются на сервере, и другой компьютер { $account } может восстановить их.
device-remove-files = Пароль общего ресурса { $account } изменится, и другие сопряженные компьютеры { $account } получат новый пароль.
device-remove-confirm = Удалить
device-removed = { $name } был удален
device-remove-failed = Компьютер не был удален
pairing-code-title = Сопряжение { $device }
pairing-code-body = { $account } объединяется с { $device }. Введите этот код на { $device }.
pairing-code-label = Код сопряжения
pairing-code-expires = Срок действия истекает через { $time }
pairing-code-hint = Если вы этого не начинали, не сообщайте код и отмените сопряжение. Код работает только на одну попытку.
pairing-code-hint-console = Если не вы это начали, не делитесь кодом. Код работает только на одну попытку.
pairing-code-cancel = Отменить сопряжение
pairing-cancel-failed = Спаривание не было отменено

## Settings: apps and AI
settings-apps-title = Приложения
settings-plain-ports = Обычные веб-адреса в домашней сети
settings-plain-ports-hint = Приложения также отвечают на http://{ $server }.local и на своём порту. Отключите это, чтобы использовать только их безопасные адреса.
settings-plain-ports-open-title = Открыть простые веб-адреса приложений?
settings-plain-ports-close-title = Закрыть простые веб-адреса приложений?
settings-plain-ports-open = Открытие и перезапуск приложений
settings-plain-ports-close = Закройте и перезапустите приложения
settings-plain-ports-opened = Простые веб-адреса приложений открыты
settings-plain-ports-closed = Приложения отвечают только по своим безопасным адресам
settings-ai-title = AI
settings-ai-ready = Сопряженные компьютеры и приложения могут использовать AI сервера.
settings-ai-running = Работает
settings-ai-stopped = Не работает
settings-ai-models = Модели: { $models }
settings-ai-no-models = На сервере AI нет моделей.
settings-ai-no-models-hint = Добавьте модель на сервер, чтобы использовать ее с сопряженных компьютеров и приложений.
settings-ai-off = Сервер AI не работает
settings-ai-off-hint = Сопряженные компьютеры продолжают использовать свой собственный AI. Установите службу AI на сервере, чтобы обмениваться более крупными моделями.
boot-title = Безопасность загрузки и диска
boot-description = Как этот сервер запускается и защищает свой системный диск.
boot-on = Вкл.
boot-off = Выкл.
boot-unavailable = Недоступно
boot-secure = Безопасная загрузка
boot-secure-on = Прошивка запускает только подписанное загрузочное программное обеспечение, и система должна иметь собственный ключ этого сервера.
boot-secure-off = Выключено в прошивке, чтобы сервер также запускал программное обеспечение, не подписанное на него.
boot-secure-unavailable = В микропрограмме этого сервера нет Secure Boot, или он запущен в устаревшем режиме (BIOS).
boot-lockdown = Блокировка ядра
boot-lockdown-on = Блокирует неподписанные модули ядра и другие способы изменения работающего ядра даже для администраторов.
boot-lockdown-off = Выключено: этот сервер был установлен до того, как блокировка была частью сервера enzimOS, или он запускал другую систему.
boot-disk = Шифрование системного диска
boot-encrypted = Зашифрованный
boot-not-encrypted = Не зашифровано
boot-disk-encrypted = Система и ключи этого сервера зашифрованы. Пулы хранения на других дисках этим не шифруются.
boot-disk-plain = Переустановите сервер, чтобы зашифровать его системный диск. Пулы хранения на других дисках сохраняются.
boot-unlock = Разблокировка при запуске
boot-unlock-automatic = Автоматически
boot-unlock-setting-up = Настройка
boot-unlock-recovery = Ключ восстановления
boot-unlock-sealed = TPM разблокирует диск, когда сервер запускает свою собственную подписанную систему, в том числе после обновлений. Если настройки загрузки изменятся, сервер запросит ключ восстановления.
boot-unlock-first-start = Разблокируется автоматически. Настройка завершится при следующем запуске.
boot-unlock-custom = TPM разблокирует диск с помощью настройки, выполненной вне панели управления.
boot-unlock-none = Введите ключ восстановления на экране сервера при каждом запуске или настройте автоматическую разблокировку ниже.
boot-unlock-no-tpm = На этом сервере нет TPM: вводите ключ восстановления на экране сервера при каждом запуске.
boot-rebind = Настройте автоматическую разблокировку заново.
boot-rebind-hint = После того, как сервер запросил ключ восстановления при запуске, например, после включения Secure Boot или обновления прошивки.
boot-rebind-button = Настраивать…
boot-rebind-title = Разблокировать снова автоматически?
boot-rebind-body = TPM будет разблокировать диск каждый раз, когда сервер запускается так же, как и в этот раз. Введите ключ восстановления, который вы записали при установке. Он не сохраняется.
boot-recovery-key = Ключ восстановления
boot-rebind-confirm = Настраивать
boot-rebind-done = Диск снова автоматически разблокируется
boot-enable-title = Включите Secure Boot
boot-enable-note = Включение Secure Boot меняет способ запуска сервера, поэтому при этом запуске он запрашивает ключ восстановления. Подготовьте ключ, а затем снова настройте здесь автоматическую разблокировку.
boot-enable-firmware = Подключите экран и клавиатуру, перезагрузите сервер и включите Secure Boot в настройках его прошивки. Если он не запустится, также разрешите сторонние сертификаты (Microsoft UEFI CA) там.
boot-enable-mok = При следующем запуске нажмите клавишу, когда появится синий менеджер MOK. Выберите «Зарегистрировать ключ с диска», выберите загрузочный раздел, затем ENROLL_THIS_KEY.cer.
boot-enable-fingerprint = Убедитесь, что отпечаток пальца:
boot-enable-reboot = Подтвердите, затем выберите «Перезагрузить».

## System updates
updates-title = Обновления
updates-unavailable = Обновления недоступны
updates-description = Какой выпуск работает на этом сервере и когда он обновляется.
updates-release = Выпуск { $sequence } · { $released }
updates-release-unknown = Релиз неизвестен
updates-checking = Проверка обновлений…
updates-never-checked = Еще не проверено.
updates-check-error = Последняя проверка не удалась: { $error }
updates-available = Выпуск { $sequence } доступен.
updates-up-to-date = До настоящего времени. Проверил { $when }.
updates-check = Проверьте сейчас
updates-checking-short = Проверка…
updates-check-failed = Не удалось проверить наличие обновлений
updates-install = Обновлять…
updates-install-title = Установить выпуск { $sequence }
updates-install-confirm = Обновить и перезапустить
updates-installed = Обновление установлено. Сервер перезапускается.
updates-restore-point = Точка восстановления
updates-restore-point-hint = Система, как и в версии { $sequence }, сохранила { $when }. Ваши данные не являются его частью.
updates-restore-point-hint-unknown = Система, какая была до последнего обновления, сохранила { $when }. Ваши данные не являются его частью.
updates-no-restore-point = Точки восстановления пока нет
updates-no-restore-point-hint = Каждое обновление сохраняет систему в том виде, в котором она была, поэтому вы можете вернуться назад. Сохраняется только последний.
updates-roll-back = Откатиться назад…
updates-roll-back-title = Вернуться к точке восстановления
updates-roll-back-confirm = Откатиться и перезапустить
updates-rolling-back = Сервер перезагружается и возвращается к точке восстановления.
updates-automatic = Автоматические обновления
updates-automatic-hint-on = Устанавливает новые выпуски в это время каждый день, затем перезагружается. Приложения останавливаются на несколько минут.
updates-automatic-hint-off = Выключенный. Обновления устанавливаются только по вашему выбору.
updates-automatic-time = Время суток
updates-schedule-failed = Не удалось изменить автоматические обновления
updates-custom = Пользовательский
updates-custom-source = Обновления происходят из другого источника
updates-custom-source-hint = { $url }, подписанный ключом { $key }.
updates-default-source = Использовать источник по умолчанию
updates-default-source-title = Снова получайте обновления с enzim.dev
updates-default-source-done = Обновления снова приходят с сайта enzim.dev.
updates-unsupported = Этот сервер не может обновляться сам
updates-unsupported-hint = Он был установлен до появления обновлений. Чтобы получать обновления, переустановите его. Пулы на других дисках сохраняются и их можно импортировать снова. Настройки, учетные записи и сопряженные компьютеры настраиваются заново.
updates-reinstall-needed = Требуется переустановка
plan-update-released = Выпущенный
plan-update-restore-point = Система в ее нынешнем виде сохраняется как точка восстановления. Если обновленная система не запускается, сервер возвращается к ней сам.
plan-update-restore-point-replaced = Система в ее нынешнем виде заменяет текущую точку восстановления. Если обновленная система не запускается, сервер возвращается к ней сам.
plan-update-restart = Сервер перезагружается после установки обновления.
plan-update-restart-apps = Сервер перезагружается после установки обновления. { $apps } остановитесь и затем начните заново.
plan-update-packages = { $count ->
    [one]1 пакет изменений
   *[other]{ $count } пакеты меняются
}
plan-update-new = новый, { $version }
plan-rollback-target = Возвращается к
plan-rollback-to-unknown = Система такая, какой она была до последнего обновления
plan-rollback-keeps = Пулы, общие ресурсы, снимки и данные приложений не изменяются.
plan-rollback-undoes = Изменения в настройках, учетных записях и сопряженных компьютерах, внесенные после обновления, будут отменены.
plan-rollback-restart = Сервер перезагружается для завершения.
plan-rollback-restart-apps = Сервер перезагружается для завершения. { $apps } остановитесь и затем начните заново.
step-update-verify = Проверка подлинности обновления…
step-update-download = Загрузка обновления…
step-apps-stop = Остановка приложений…
step-restore-point = Сохранение точки восстановления…
step-update-install = Установка обновления…
step-boot-update = Подготовка новой системы к запуску…
step-restart = Перезапуск…

## Linked servers
nav-servers = Серверы
nav-network = Сеть
servers-title = Серверы
servers-description = Этот сервер и связанные с ним серверы enzimOS. Для связывания необходим администратор обоих серверов.
servers-link = Связать сервер
servers-unavailable = Серверы недоступны
servers-this = Этот сервер
servers-linked-by = { $host } · ссылка предоставлена ​​{ $account } { $when }
servers-none = Никакие другие серверы не связаны
servers-none-hint = Свяжите другой сервер enzimOS, чтобы увидеть его здесь и на странице серверов этого сервера.
servers-open = Открыть
servers-unlink = Отсоединить…
servers-unlink-title = Отсоединить { $name }?
servers-unlink-body = { $name } и { $server } перестают показывать друг друга. Ни на одном из серверов ничего не удаляется, и вы можете связать их снова.
servers-unlink-confirm = Отсоединить
servers-unlinked = { $name } отключен
servers-unlink-failed = Не удалось отключить сервер
servers-linked = { $name } связан
servers-state-good = Хороший
servers-state-attention = Требует внимания
servers-state-unreachable = Не отвечаю
servers-state-unlinked = Отключено там
servers-unreachable-hint = Оно не ответило. Возможно, он выключен или находится в другой сети.
servers-unreachable-since = Последний ответ { $when }. Возможно, он выключен или находится в другой сети.
servers-unlinked-hint = Он больше не принимает этот сервер. Отключите его здесь, а затем привяжите снова, если хотите.
servers-apps = Приложения
servers-apps-running = { $running } из { $installed } работает
servers-computers = Компьютеры
servers-computers-count = { $count ->
    [one]1 пара
   *[other]{ $count } в паре
}
servers-processor = Процессор
servers-memory = Память
servers-of = { $used } из { $total }
servers-pool-used = Пространство, использованное в { $name }
servers-no-pools = Бассейнов пока нет.
servers-version-uptime = Версия { $version } · работает для { $uptime }
servers-link-title = Связать сервер
servers-link-body = Войдите в систему под учетной записью администратора другого сервера. Затем этот сервер отображает на своей приборной панели и экране шестизначный код, который вы вводите здесь.
servers-link-looking = Ищем серверы в этой сети…
servers-link-nearby = Серверы в этой сети
servers-link-address = Сервер
servers-link-address-hint = Его имя, например nas.local, или его адрес.
servers-link-account = Администратор на этом сервере
servers-link-account-hint = Аккаунт на другом сервере, а не на этом.
servers-link-totp = Этому объяснению необходим второй фактор.
servers-link-totp-label = Код из приложения-аутентификатора
servers-link-continue = Продолжить
servers-link-code-title = Введите код от { $server }
servers-link-code-body = { $server } теперь отображает шестизначный код на своей приборной панели и на собственном экране. Введите это здесь.
servers-link-code = Код
servers-link-confirm = Связь
servers-link-unreachable = Другой сервер не ответил. Проверьте его имя и то, что он включен и находится в этой сети.
pairing-link-title = { $device } хочет установить ссылку
pairing-link-body = { $account } связывает сервер { $device } с этим. Введите этот код на { $device }.
pairing-link-hint = Если не вы это начали, не делитесь кодом и отмените ссылку. Код работает только на одну попытку.
pairing-link-hint-console = Если не вы это начали, не делитесь кодом. Код работает только на одну попытку.
pairing-link-cancel = Не связывать

## Changing a pool's layout

vdev-mirror = Зеркало дисков { $count }
vdev-raidz1 = RAIDZ1 из { $count } дисков
vdev-raidz2 = RAIDZ2 из { $count } дисков
vdev-raidz3 = RAIDZ3 из { $count } дисков
vdev-disk = Один диск
vdev-role-data = Данные · { $kind }
vdev-role-special = Специальные (метаданные и небольшие файлы) · { $kind }
vdev-role-cache = Чтение кэша · { $kind }
vdev-role-log = Запись журнала · { $kind }
vdev-role-spare = Запасной · { $kind }
vdev-role-dedup = Таблица дедупликации · { $kind }
pool-activity = Работа в фоновом режиме
pool-cache-remove = Удалить
pool-change = Сменить бассейн…
pool-change-title = Изменить { $name }
pool-change-advanced = Дополнительно
pool-datasets = Наборы данных
pool-change-special-disks = Выберите 2 или 3 твердотельных накопителя.
pool-change-cache-disks = Выберите SSD
pool-change-no-ssds = Никаких пустых SSD. Кэш чтения и быстрые твердотельные накопители для метаданных помогают только твердотельным накопителям, поэтому жесткие диски не предлагаются.
pool-change-disks = { $count ->
    [one]Выберите диск
   *[other]Выберите диски { $count } или более.
}
pool-change-no-disks = Никаких пустых дисков. Добавьте диск на сервер или удалите диск со старыми данными в разделе «Диски».
pool-change-cache = Добавьте кеш чтения SSD.
pool-change-cache-why = Сохраняет копии часто читаемых файлов на быстром диске. Безопасно: если диск выйдет из строя, ничего не потеряется, поэтому достаточно одного диска.
pool-change-cache-title = Добавьте кеш чтения в { $name }.
pool-change-cache-hint = Выберите быстрый диск, например NVMe SSD. Это ускоряет чтение файлов, которые вы часто открываете; пишет не быстрее.
pool-change-cache-confirm = Стереть и добавить как кеш
pool-change-cache-done = Кэш чтения добавлен в { $name }.
pool-change-space = Добавьте диски, чтобы получить больше места
pool-change-space-why = Добавляет группу дисков с той же защитой, что и остальная часть пула.
pool-change-space-title = Добавьте диски в { $name }
pool-change-space-hint = { $count ->
    [one]Добавьте один диск. Пул распределяет новые файлы по всем своим дискам.
   *[other]Добавьте диски { $count } или несколько так же, как и другие диски пула. Диски одинакового размера не занимают места.
}
pool-change-space-single-warning = В этом пуле нет копий. Добавление диска увеличивает пространство, но при потере любого диска теряется весь пул. Вместо этого добавьте зеркальный диск, чтобы сохранить копию.
pool-change-space-confirm = Удалить и добавить
pool-change-space-done = Диски добавлены в { $name }
pool-change-attach-raidz = Добавьте один диск в RAIDZ
pool-change-attach-raidz-why = Расширение RAIDZ: пул увеличивается примерно на один диск, пока он остается в сети. Файлы, написанные ранее, сохраняют свою старую структуру четности до тех пор, пока не будут перезаписаны.
pool-change-attach-mirror = Добавить зеркальный диск
pool-change-attach-mirror-why = Сохраняет полную копию всего на другом диске, поэтому пул выдерживает потерю одного диска.
pool-change-attach-title = Добавьте диск в { $name }
pool-change-attach-hint = Выберите диск по крайней мере такого же размера, как диски пула. Копирование выполняется в фоновом режиме; бассейн остается пригодным для использования.
pool-change-attach-confirm = Удалить и добавить
pool-change-attach-done = { $name } принимает новый диск
pool-change-upgrade = Замените диск на больший
pool-change-upgrade-why = Меняйте диски местами по одному, пока пул сохраняет свою защиту. Как только каждый диск в группе становится больше, пул увеличивается сам по себе.
pool-change-upgrade-title = Замените диск { $name } на диск большего размера.
pool-change-upgrade-hint = Старый диск будет использоваться до тех пор, пока на новом не будет полной копии, а затем он покинет пул со старыми данными, пока вы его не удалите. Аналогичным образом замените остальные.
pool-change-upgrade-old = Диск, который нужно вынуть
pool-change-upgrade-new = Диск большего размера для установки
pool-change-upgrade-confirm = Сотрите новый диск и замените
pool-change-upgrade-done = { $name } теперь использует диск большего размера.
pool-change-special = Добавьте быстрые твердотельные накопители для списков папок и небольших файлов.
pool-change-special-why = Размещает метаданные и файлы пула размером до 64 KB на быстрых твердотельных накопителях. Только зеркально: в случае его потери теряется весь пул.
pool-change-special-title = Добавьте быстрые твердотельные накопители в { $name }.
pool-change-special-hint = Выберите два или три SSD; они становятся зеркалом. Списки папок и небольшие файлы обрабатываются быстрее.
pool-change-special-warning = Специальный vdev навсегда становится частью пула. Если все его диски выйдут из строя, каждый файл в { $name } будет потерян, даже на других дисках. Используйте хорошие твердотельные накопители, а не диски USB.
pool-change-special-confirm = Удалить и добавить SSD
pool-change-special-done = Быстрые SSD добавлены в { $name }
pool-change-remove-cache-title = Удалить кэш чтения из { $name }?
pool-change-remove-cache-hint = Ничего не потеряно: в кэше хранятся только копии. Диск сохраняет старые данные до тех пор, пока вы их не удалите.
pool-change-remove-cache-confirm = Удалить
pool-change-remove-cache-done = Кэш чтения удален из { $name }.
pool-change-delete = Удалить этот пул
pool-change-delete-why = Удаляет пул и его общие ресурсы и освобождает его диски. На дисках могут храниться читаемые данные, пока вы их не удалите.
pool-change-delete-title = Удалить { $name }?
pool-change-delete-hint = В обзоре указано, что зависит от { $name }. Его общие ресурсы и приложения, которые его используют, сначала удаляются.
pool-change-delete-warning = Каждый файл, снимок и резервная копия в { $name } удаляются навсегда. Сначала скопируйте все, что вам нужно.
pool-change-delete-type = Введите { $name } для подтверждения.
pool-change-delete-confirm = Удалить пул
pool-change-delete-done = { $name } удален; на его дисках могут храниться читаемые данные, пока вы их не удалите.
step-pool-add = Добавляем диски…
step-pool-expand = Начинаем расширение…
step-pool-mirror = Подключаем диск…
step-pool-remove-device = Удаление диска…
step-pool-stop-apps = Остановка и удаление приложений…
step-pool-remove-shares = Удаление его акций…
step-pool-destroy = Удаление пула…
step-disk-erase = Очистка диска…
plan-step-checking-disks = Убедитесь, что диски те, которые вы выбрали.
plan-step-pool-add = Добавьте диски в пул
plan-step-pool-expand = Расширьте RAIDZ на один диск; оно заканчивается в фоновом режиме
plan-step-pool-mirror = Прикрепите диск; копирование завершается в фоновом режиме
plan-step-pool-remove-device = Удалить кеш-диск из пула
plan-step-pool-stop-apps = Остановите и удалите приложения, которые его используют.
plan-step-pool-remove-shares = Удалить его акции
plan-step-pool-destroy = Удалить пул
plan-step-disk-erase = Стереть весь диск
plan-added = Добавляет
plan-cache-safe = Кэш хранит только копии: его потеря никогда не приведет к потере данных.
plan-special-risk = При потере этого специального vdev теряется весь пул. Это зеркало, поэтому один из его дисков может спокойно выйти из строя.
plan-no-redundancy = Пул не хранит копий: потеря любого из его дисков приводит к потере всего.
plan-expands = Файлы, записанные до расширения, сохраняют свою старую структуру четности до тех пор, пока они не будут перезаписаны.
plan-destroys = Все в пуле удаляется.
plan-removes-shares = Удалены общие ресурсы: { $shares }.
plan-removes-apps = Приложения удалены (их данные в этом пуле удалены): { $apps }
plan-removes-backups = Резервные копии устройств, хранящиеся здесь, удаляются: { $dataset }.
plan-removes-datasets = Наборы данных удалены: { $datasets }
plan-removes-snapshots = { $count ->
    [one]Один снимок удален.
   *[other]{ $count } снимков удалено.
}
plan-upgrade = Старый диск остается в пуле до тех пор, пока на новом не будет полной копии.
plan-removed-disks = Покидает бассейн

## Files

files-title = Файлы
files-description = Файлы в общих папках вы можете открывать, так как ваши компьютеры видят их по сети.
files-share = Общая папка
files-location = Расположение
files-upload = Загрузить
files-new-folder = Новая папка
files-no-shares = Акций для открытия пока нет
files-no-shares-hint = Администратор предоставляет вам доступ к странице «Общие ресурсы».
files-read-only = Вы можете просмотреть и скачать с { $share }, но не изменить его.
files-empty = Эта папка пуста.
files-empty-writable = Эта папка пуста. Перетащите сюда файлы или воспользуйтесь функцией «Загрузить».
files-drop-hint = Перетащите сюда файлы, чтобы загрузить их в эту папку.
files-name = Имя
files-size = Размер
files-modified = Модифицированный
files-select-all = Выбрать все
files-select = Выберите { $name }
files-selected = { $count ->
    [one]1 выбрано
   *[other]{ $count } выбрано
}
files-download = Скачать
files-rename = Переименовать
files-move = Двигаться
files-delete = Удалить
files-restore = Восстановить
files-snapshots = Более ранние версии
files-other-snapshot = В другой раз
files-snapshots-title = Более ранние версии { $share }
files-snapshots-hint = Снимки сохраняют общий ресурс в прежнем виде. Откройте один, чтобы осмотреться и восстановить из него файлы.
files-snapshots-none = Снимков пока нет. Включите их для набора данных этого общего ресурса на странице «Снимки».
files-in-snapshot = Вы смотрите на этот общий ресурс таким, каким он был на { $when }. Он доступен только для чтения; выберите файлы и восстановите их.
files-back-to-now = Назад в настоящее время
files-snapshot-manual = Снято вручную: { $name }
files-uploads = Загрузка
files-move-to = Перейти к
files-move-no-folders = Здесь нет папок.
files-mkdir-title = Новая папка
files-mkdir-confirm = Создать
files-mkdir-done = Папка создана
files-rename-title = Переименуйте «{ $name }»
files-rename-confirm = Переименовать
files-rename-done = Переименован
files-move-title = { $count ->
    [one]Переместить «{ $name }»
   *[other]Переместить { $count } элементов
}
files-move-confirm = Переместитесь сюда
files-move-done = { $count ->
    [one]Взолнованный
   *[other]{ $count } элементов перемещено
}
files-delete-title = { $count ->
    [one]Удалить «{ $name }»?
   *[other]Удалить элементы { $count }?
}
files-delete-body = Удаленные файлы исчезают навсегда.
files-delete-body-snapshots = Вы можете вернуть их из более ранней версии, пока сохраняется ее снимок.
files-delete-confirm = Удалить
files-delete-done = { $count ->
    [one]Удалено
   *[other]{ $count } элементов удалено
}
files-restore-title = { $count ->
    [one]Восстановить «{ $name }»?
   *[other]Восстановить элементы { $count }?
}
files-restore-body = Они копируются обратно такими, какими они были на { $when }. Одноименные файлы теперь сохраняются; восстановленным копиям присваивается номер.
files-restore-confirm = Восстановить
files-restored = { $count ->
    [one]Восстановлен
   *[other]{ $count } элементов восстановлено
}

## Maintenance

settings-maintenance = Обслуживание
settings-logs = Журналы
settings-logs-hint = То, что записал сервер, самое новое последним. Полезно, когда что-то не работает.
settings-logs-source = Какие журналы
settings-logs-show = Показать
settings-logs-refresh = Обновить
settings-logs-empty = Ничего не зарегистрировано.
settings-logs-problems = Предупреждения и ошибки
settings-logs-server = enzimOS Сервер
settings-logs-storage = Пулы и диски
settings-logs-shares = Акции
settings-logs-network = Сеть и VPN
settings-logs-apps = Приложения
settings-logs-vms = Виртуальные машины
settings-logs-updates = Обновления
settings-restart = Перезапустить
settings-restart-hint = Приложения и общие ресурсы автоматически останавливаются и запускаются заново.
settings-restart-button = Перезапустить
settings-restart-title = Перезапустить { $server }?
settings-restart-done = Перезапуск; приборная панель возвращается через минуту или две
settings-shutdown = Выключить
settings-shutdown-hint = Выключает сервер. Запустите его снова с помощью кнопки питания.
settings-shutdown-button = Выключить
settings-shutdown-title = Выключить { $server }?
settings-shutdown-done = Выключение
step-power-restart = Перезапуск…
step-power-shutdown = Выключение…
plan-step-power-restart = Перезапустите через несколько секунд
plan-step-power-shutdown = Выключить через несколько секунд
plan-power-restart = Общие ресурсы и приложения недоступны до тех пор, пока сервер не вернется, обычно через минуту или две.
plan-power-shutdown = Общий доступ, приложения и резервные копии прекращаются до тех пор, пока кто-нибудь снова не включит сервер с помощью кнопки питания.
plan-power-apps-restart = Эти приложения останавливаются и запускаются снова: { $apps }
plan-power-apps-shutdown = Эти приложения останавливаются: { $apps }

## Notification agents

alerts-title = Уведомления
alerts-description = Где сервер сообщает вам о сбоях дисков, пулов, обновлений и приложений, помимо этой панели управления и ваших сопряженных компьютеров.
alerts-add = Добавить службу уведомлений
alerts-unavailable = Службы уведомлений не могут быть загружены
alerts-none = Сообщается только об этой приборной панели и сопряженных компьютерах.
alerts-none-hint = Добавьте электронную почту, приложение для телефона, например ntfy или Pushover, или чат, чтобы узнавать о проблемах вдали от дома.
alerts-test = Тест
alerts-test-sent = Тест отправлен через { $name }
alerts-test-failed = { $name } не удалось отправить тест
alerts-saved = { $name } сохранено
alerts-removed = { $name } удален
alerts-remove = Удалить
alerts-save = Сохранить
alerts-save-test = Сохранить и отправить тест
alerts-failing = неудачно
alerts-off = Выкл.
alerts-last-failed = последняя отправка не удалась: { $error }
alerts-kind = Услуга
alerts-name = Имя
alerts-optional = (необязательный)
alerts-secret-kept = Сохранено; оставьте пустым, чтобы сохранить его
alerts-min-level = Уровень
alerts-level-info = Все
alerts-level-success = Все
alerts-level-warning = Предупреждения и ошибки
alerts-level-error = Только ошибки
alerts-events = Отправьте меня
alerts-enabled = Отправлять уведомления
alerts-summary = Ежедневная сводка
alerts-summary-hint = Пулы, диски, приложения и дневные предупреждения один раз в день для служб, у которых установлен флажок «Сводка за день».
alerts-summary-never = Никогда
alerts-summary-saved = Ежедневная сводка на { $hour }
alerts-summary-off-saved = Нет ежедневной сводки
alerts-kind-smtp = Электронная почта
alerts-kind-ntfy = ntfy
alerts-kind-gotify = Готифай
alerts-kind-pushover = Пушовер
alerts-kind-discord = Раздор
alerts-kind-telegram = Телеграмма
alerts-kind-slack = Слабый
alerts-kind-webhook = Вебхук
alerts-kind-smtp-hint = Отправляет электронную почту через SMTP-сервер вашего почтового провайдера. Большинству из них требуется пароль приложения, а не обычный.
alerts-kind-ntfy-hint = Отправляется в приложение ntfy на вашем телефоне. Выберите название темы, о котором никто не догадается, или используйте собственный сервер ntfy с токеном.
alerts-kind-gotify-hint = Отправляет на ваш собственный сервер Gotify. Создайте там приложение и вставьте его токен.
alerts-kind-pushover-hint = Отправляет в приложение Pushover. Ваш пользовательский ключ находится на pushover.net; создайте там приложение для токена.
alerts-kind-discord-hint = Публикации на канале Discord. В настройках канала создайте вебхук и вставьте его адрес.
alerts-kind-telegram-hint = Отправки от Telegram-бота. Создайте его с помощью @BotFather, отправьте ему сообщение, затем вставьте его токен и свой чат ID.
alerts-kind-slack-hint = Публикации на канале Slack через входящий вебхук.
alerts-kind-webhook-hint = Публикует JSON (сервер, событие, уровень, заголовок, тело, время) на любой адрес. С секретом каждый запрос содержит заголовок X-Enzimos-Signature HMAC-SHA256.
alerts-field-host = SMTP-сервер
alerts-field-port = Порт
alerts-field-security = Шифрование
alerts-field-user = Имя пользователя
alerts-field-password = Пароль
alerts-field-from = От
alerts-field-to = Кому (несколько через запятую)
alerts-field-server = Сервер
alerts-field-topic = Тема
alerts-field-token = Токен
alerts-field-chat = Чат ID
alerts-field-url = Адрес
alerts-field-secret = Секрет подписания
alerts-security-starttls = СТАРТЛС (порт 587)
alerts-security-tls = TLS (порт 465)
alerts-security-none = Нет (только локальные реле)
alerts-event-disks = Здоровье диска
alerts-event-temperature = Температура диска
alerts-event-smart = SMART-тесты
alerts-event-burn-in = Запись диска
alerts-event-pools = Здоровье бассейна
alerts-event-checks = Скрабы и проверки четности
alerts-event-power = ИБП и питание
alerts-event-network = Сеть и VPN
alerts-event-apps = Приложения
alerts-event-automation = Автоматизация
alerts-event-replication = Репликация
alerts-event-vms = Виртуальные машины
alerts-event-updates = Обновления
alerts-event-backups = Резервные копии
alerts-event-devices = Сопряженные компьютеры
alerts-event-system = Другой
alerts-event-summary = Ежедневная сводка

## Logs, diagnostics, disk checks and burn-in

settings-logs-since = От
settings-logs-since-hour = Последний час
settings-logs-since-day = Последний день
settings-logs-since-boot = С момента запуска сервера
settings-logs-since-week = Последняя неделя
settings-logs-since-all = Все сохранено
settings-logs-search = Поиск
settings-logs-search-hint = Слова, которые нужно искать
settings-logs-save = Сохранить как файл
settings-diagnostics = Диагностика
settings-diagnostics-hint = Один файл, которым можно поделиться с кем-то, кто поможет вам: журналы, хранилище, отчеты о дисках и версии. Имена, учетные записи, серийные номера и адреса удаляются.
settings-diagnostics-download = Скачать
disk-checks-title = Проверка диска
disk-checks-description = Диски проверяют себя, пока продолжают работать, и сервер предупреждает, когда они перегреваются.
disk-checks-unavailable = Невозможно загрузить проверки диска
disk-checks-short = Быстрая самопроверка
disk-checks-short-hint = Около двух минут на диск; проверяет электронику диска и образец его поверхности.
disk-checks-long = Полная самопроверка
disk-checks-long-hint = Читает весь диск; часов на больших дисках. Он работает в фоновом режиме и немного замедляет работу диска.
disk-checks-temperatures = Предупреждать, когда диски достигают температуры (°C)
disk-checks-hdd-warning = Жесткий диск: теплый
disk-checks-hdd-critical = Жесткий диск: слишком горячий
disk-checks-ssd-warning = SSD: тепло
disk-checks-ssd-critical = SSD: слишком жарко
disk-checks-save = Сохранить
disk-checks-saved = Проверки диска сохранены.
disk-checks-not-saved = Проверки диска не сохранились
disk-smart-none = Этот диск не сообщает данные SMART.
disk-smart-none-hint = Корпуса USB и виртуальные диски часто скрывают это. За его здоровьем невозможно следить.
disk-temperature = Температура
disk-hours = Включено
disk-hours-value = { $hours } часов
disk-years = { $years } лет
disk-health = Здоровье
disk-test-short = Проведите быстрый тест
disk-test-long = Запустите полный тест
disk-test-unsupported = Этот диск не поддерживает самотестирование.
disk-test-running = Выполняется самотестирование: осталось { $remaining }%
disk-test-started-short = Запущено быстрое самотестирование
disk-test-started-long = Началось полное самотестирование
disk-test-minutes = Диск ожидает, что это займет { $minutes } минут.
disk-tests = Самотестирование
disk-tests-none = Самотестирования пока не зарегистрировано.
disk-test-kind = Тест
disk-test-result = Результат
disk-test-at = Когда
disk-test-hours = в { $hours } часов
disk-attributes = { $count ->
    [one]1 SMART-атрибут
   *[other]{ $count } SMART-атрибуты
}
disk-attribute = Атрибут
disk-attribute-value = Ценить
disk-attribute-worst = Худший
disk-attribute-threshold = Порог
disk-attribute-raw = Сырой
burn-in = Выгорание
burn-in-why = Проверьте этот диск, прежде чем доверять ему данные
burn-in-why-hint = Новый или подержанный диск выходит из строя чаще всего в первые недели. Обжигание обнаруживает это сейчас.
burn-in-start = Сгореть…
burn-in-again = Сгореть снова…
burn-in-title = Записать в { $model }
burn-in-explain = Сервер записывает и считывает весь диск, затем диск выполняет полную самопроверку. Счетчики, показывающие износ, сравниваются до и после. Тем временем вы можете использовать сервер; этот диск не может присоединиться к пулу, пока он не закончится.
burn-in-mode = Тест
burn-in-mode-write = Запись и проверка (стирание диска)
burn-in-mode-read = Только чтение (сохраняет то, что на нем есть)
burn-in-mode-write-hint = Четыре шаблона по всему диску: здесь около { $hours } часов плюс самотестирование. Тщательный тест новых дисков.
burn-in-mode-read-hint = Считывает каждый блок один раз: около { $hours } часов плюс самопроверка. Находит нечитаемые области, но не слабые.
burn-in-confirm-write = Стереть и записать
burn-in-confirm-read = Запустить
burn-in-started-toast = Началось обжиг; тебе скажут, когда это закончится
burn-in-phase-badblocks = Тестируем каждый блок
burn-in-phase-smart = Ожидание полного самотестирования диска
burn-in-phase-done = Завершение
burn-in-started = Начало работы { $when } · { $mode }
burn-in-stop = Остановить
burn-in-stop-title = Остановить выгорание?
burn-in-stopped-toast = Прожиг остановлен
burn-in-result-passed = Обжиг пройден
burn-in-result-failed = Запись не удалась
burn-in-result-stopped = Выгорание остановлено до конца
burn-in-badge-passed = Прошел обжиг
burn-in-badge-failed = Не удалось прожечь
burn-in-badge-stopped = Остановлено
burn-in-badge-running = Выгорание { $percent }%
burn-in-counter = Прилавок
burn-in-before = До
burn-in-after = После
burn-in-bad-blocks = Обнаружены плохие блоки
burn-in-counter-reallocated = Замененные сектора
burn-in-counter-pending = Нестабильные сектора
burn-in-counter-uncorrectable = Нечитаемые сектора
burn-in-counter-crcErrors = Ошибки кабеля
burn-in-counter-mediaErrors = Ошибки СМИ
burn-in-smart-test = Полная самопроверка
burn-in-smart-passed = Прошедший
burn-in-smart-failed = Ошибка
burn-in-smart-unavailable = Недоступно
step-smart-test = Запуск самотестирования…
step-burn-in-start = Начинаем прожиг…
step-burn-in-stop = Остановить выгорание…
plan-step-smart-test = Запустить самотестирование
plan-step-burn-in-start = Запуск записи в фоновом режиме
plan-step-burn-in-stop = Остановить выгорание
plan-burn-in-estimate = Около { $hours } часов
plan-takes = Берет
alerts-change = Изменить { $name }
alerts-remove-title = Удалить { $name }?
alerts-remove-body = Сервер перестает отправлять туда уведомления. Его настройки и секреты удалены.
alerts-needs-fields = Заполните поля, которые не являются обязательными.
alerts-needs-event = Отметьте хотя бы одно, что нужно отправить.
alerts-summary-needs-service = Сначала добавьте услугу
alerts-allow-lan = Разрешить локальную сеть
alerts-allow-lan-warning = Позволяет осуществлять доставку на частные адреса LAN (RFC1918/ULA), для локальных ntfy, Gotify, веб-перехватчиков или почтовых ретрансляторов. Адреса обратной связи и локальные адреса остаются заблокированными.
settings-maintenance-description = Журналы, резервные копии, перезагрузка и выключение.
disk-checks-hdd = Жесткие диски
disk-checks-ssd = SSDs
disk-checks-temperature-hint = Теплый предупреждает; слишком жарко - ошибка.
disk-checks-warm = Теплый
disk-checks-hot = Слишком жарко
disk-checks-invalid = Теплое должно быть ниже слишком горячего, от 25 до 95 °C.
disk-test-quick = Быстрый
disk-test-full = Полный
disk-test-passed = Прошедший
disk-test-just-now = Прямо сейчас
disk-test-hours-ago = { $hours ->
    [one]Час назад
   *[other]{ $hours } часов назад
}
disk-test-days-ago = { $days } дней назад


## Power: UPS, power button, disk spin-down
power-title = Питание
power-description = Что происходит при отключении питания, что делает кнопка питания и когда неактивные жесткие диски отдыхают.
power-unavailable = Настройки электропитания недоступны.
power-ups = UPS
power-ups-off-hint = ИБП поддерживает работу сервера при кратковременных отключениях электроэнергии и позволяет ему завершить работу до того, как разрядится батарея.
power-ups-unreachable = Сервер не может связаться с ИБП
power-ups-state-mains = От сети
power-ups-state-battery = Работает от батареи
power-ups-state-low = Батарея разряжена
power-ups-state-unknown = Состояние неизвестно
power-ups-charge = Заряжено { $n }%
power-ups-runtime = около { $n } мин от аккумулятора
power-ups-badge-mains = Сеть
power-ups-badge-battery = Работает от батареи
power-ups-badge-low = Батарея разряжена
power-ups-badge-unknown = Неизвестно
power-ups-badge-unreachable = Не доступен
power-ups-shutting-down = Выключение
power-ups-replace = Замените батарею
power-ups-set-up = Настраивать…
power-ups-change = Изменять…
power-ups-title = UPS
power-ups-connection = Как сервер читает ИБП
power-ups-mode-off = Нет ИБП
power-ups-mode-usb = USB кабель
power-ups-mode-network = По сети
power-ups-mode-off-hint = Сервер не следит за ИБП.
power-ups-mode-usb-hint = Кабель USB ИБП подключен к этому серверу. Большинство моделей APC, CyberPower и Eaton работают.
power-ups-mode-network-hint = Другая машина (NAS, маршрутизатор или другой сервер) подключена к ИБП и использует его совместно с NUT.
power-ups-host = Машина совместного использования ИБП
power-ups-port = Порт
power-ups-name = Имя ИБП на этой машине
power-ups-name-hint = Часто «взлетает». В настройках другой машины это видно.
power-ups-user = Пользователь
power-ups-password = Пароль
power-ups-rules = Выключиться от батареи
power-ups-rules-hint = Сервер автоматически отключается, как только достигается любое из этих значений. Приложения и общие ресурсы останавливаются в первую очередь.
power-ups-rule-charge = Когда батарея разряжена до
power-ups-rule-runtime = Когда батареи осталось так долго
power-ups-rule-after = После работы от аккумулятора в течение
power-ups-rule-off = Никогда
power-ups-no-rule = Без каких-либо правил сервер продолжает работать до тех пор, пока сам ИБП не отключит питание.
power-ups-computers = Компьютеры на одном ИБП
power-ups-computers-hint = Этим сопряженным компьютерам также приказано выключиться незадолго до сервера. Ноутбук, работающий от собственной батареи, остается включенным.
power-ups-computers-none = Сопряженных компьютеров пока нет.
power-ups-share = Поделитесь этим ИБП в сети
power-ups-share-hint = Другие машины на том же ИБП могут наблюдать за ним и вовремя отключаться (NUT, порт 3493).
power-ups-share-server = Сервер
power-ups-share-ups = Название ИБП
power-ups-share-after-save = Адрес и пароль появятся здесь после сохранения.
power-ups-save = Сохранить
power-ups-saved = Настройки ИБП сохранены.
power-ups-turned-off = Сервер больше не следит за ИБП
power-button = Кнопка питания
power-button-hint = Что делает короткое нажатие. Удерживание ее всегда выключает сервер.
power-button-poweroff = Выключить
power-button-reboot = Перезапустить
power-button-ignore = Ничего
power-spin-down = Выключите простаивающие жесткие диски
power-spin-down-hint = Жесткие диски в состоянии покоя потребляют меньше энергии и работают холоднее. Открытие первого файла после отдыха занимает несколько секунд.
power-spin-down-none = Нет жестких дисков, которые можно было бы остановить; SSD не нуждаются в отдыхе.
power-spin-never = Никогда
power-minutes = { $n } мин.
power-hours = { $n ->
    [one]1 час
   *[other]{ $n } часов
}
power-disk-default = По умолчанию ({ $time })
power-disk-spin-down = Снижение скорости для { $disk }
power-disk-asleep = Отдых
power-disk-refused = Этот привод не поддерживает таймер замедления вращения
power-save = Сохранение настроек питания
power-saved = Настройки электропитания сохранены.
power-not-saved = Настройки электропитания не сохранились
disk-asleep = Отдых

## Settings backup
config-backup = Резервное копирование настроек
config-backup-hint = Сохраняет учетные записи, общие ресурсы, пулы, приложения и уведомления в одном зашифрованном файле, поэтому новый системный диск можно настроить таким же образом. Файлы в пулах не включаются.
config-backup-download = Скачать…
config-backup-title = Загрузите резервную копию настроек
config-backup-intro = Выберите парольную фразу для шифрования файла. Он понадобится вам для восстановления; никто не сможет вернуть его вам.
config-backup-passphrase = Парольная фраза
config-backup-passphrase-hint = Минимум 12 символов. Несколько несвязанных слов работают хорошо.
config-backup-confirm = Введите пароль еще раз
config-backup-password = Ваш текущий пароль
config-backup-short = Краткая резервная копия
config-backup-differ = Парольные фразы не совпадают.
config-backup-done = Резервная копия настроек скачана.
config-backup-done-hint = Храните его где-нибудь, кроме этого сервера, с его парольной фразой.

## Restore at setup
setup-restore-question = Перенос со старого системного диска?
setup-restore = Восстановить резервную копию настроек
setup-restore-again = Восстановите резервную копию еще раз
setup-restore-discard = Отменить незавершенное восстановление
setup-restore-discarded = Незавершенное восстановление удаляется. Его бассейны остаются; его общие ресурсы отключены, пока вы не настроите их снова. Настройте сервер сейчас.
restore-title = Восстановить резервную копию настроек
restore-intro = Настройте этот сервер так, как было: учетные записи, общие ресурсы, пулы, приложения и уведомления возвращаются из файла.
restore-file = Файл резервной копии настроек
restore-pick-file = Выберите файл резервной копии.
restore-passphrase = Резервная фраза-пароль
restore-read = Чтение резервной копии
restore-reading = Чтение…
restore-new-instead = Вместо этого начните заново
restore-check-title = Восстановить эту резервную копию?
restore-check-intro = Сохранено { $server }, { $date }.
restore-accounts = Счета
restore-admin = { $name } (администратор)
restore-pools = Бассейны
restore-shares = Акции
restore-apps = Приложения
restore-notifications = Уведомления
restore-ups = UPS
restore-none = Нет
restore-apply = Восстановить
restore-restoring = Восстановление…
restore-done-title = Настройки восстановлены
restore-done-intro = Войдите, используя старый пароль своей учетной записи.
restore-apps-starting = { $apps } (запуск, который может занять несколько минут)
restore-needs-attention = Требует вашего внимания
restore-pair-again = Сопряженные компьютеры и связанные серверы необходимо снова выполнить сопряжение.
restore-sign-in = Войти
restore-back = Назад
restore-choose = Выбрать файл…
restore-no-file = Файл не выбран
power-drives = { $n ->
    [one]1 жесткий диск
   *[other]{ $n } жесткие диски
}
power-drives-own = { $n } с{ $n ->
    [one]своя собственная настройка
   *[other]свои настройки
}
power-drives-resting = { $n } сейчас отдыхает
power-disk-pool = Пул { $pool }
power-ups-show = Показать пароль
power-ups-hide = Скрыть пароль
power-ups-copy = Скопировать пароль
power-ups-copied = Пароль скопирован
restore-connect-first = Прежде чем начать, подключите диски ваших пулов: пулы, диски которых не подключены, вместе с их общими ресурсами остаются в стороне.
restore-pool-found = диски найдены
restore-pool-missing = диски не подключены
restore-pool-array = принять снова после установки
restore-pool-restored = восстановлено
restore-pool-skipped = не восстановлен
restore-disks-missing = Диски { $pools } не подключены
restore-disks-missing-hint = Подключите их и снова прочтите резервную копию, или восстановите без них и импортируйте их позже из Импорта.
restore-pool-not-connected = Пул { $pool } не был восстановлен, поскольку его диски не подключены. Соедините их, затем добавьте из импорта.
restore-array-again = Массив { $pool } возвращается, когда вы снова принимаете его из импорта.
restore-pool-failed = Не удалось импортировать пул { $pool } ({ $why }).
config-backup-done-file = Сохранено как { $file }.
burn-in-badge-incomplete = Обработка неполная
burn-in-result-incomplete = Обработка неполная
restore-pool-other-system = используется другой системой
restore-pool-imported = уже здесь
restore-pool-conflict = имя уже используется
restore-pool-conflict-notice = Подключен другой пул с таким же именем ({ $pools }). Отключите его, затем снова прочтите резервную копию.
restore-pool-not-approved = Пул { $pool } не был импортирован, поскольку он не был выбран. Вы можете добавить его позже из «Импорта».
restore-approve-title = Пулы, которые последний раз использовались другой системой
restore-approve-hint = Прежде чем импортировать эти пулы, убедитесь, что другая система выключена. Если вы не уверены, вы можете импортировать их позже.
restore-approve-pool = Импортировать { $pool }

## Network
net-title = Сеть
net-description = Имя сервера, его подключения к домашней сети и способы доступа к нему из других источников.
net-unavailable = Настройки сети недоступны
net-name-title = Имя
net-name-hint = Компьютеры в домашней сети обращаются к нему как { $host }.
net-rename = Переименовать…
net-rename-title = Переименуйте сервер
net-rename-name = Новое имя
net-rename-hint = Строчные буквы, цифры и дефисы, например «чердак».
net-rename-effect-address = Приборная панель перейдет к новому имени; вы снова авторизуетесь там.
net-rename-effect-certificate = Сервер получает новый сертификат. Браузерам, которые доверяли старому, нужен новый, предлагаемый на следующем экране.
net-rename-effect-devices = Сопряженные компьютеры, которые переключаются автоматически; те, которые выключены, должны быть сопряжены снова.
net-renamed-title = Сервер теперь { $name }.
net-renamed-body = Откройте панель управления по адресу { $host }. О парных компьютерах было сказано.
net-renamed-ca = Если ваш браузер доверял старому сертификату, загрузите новый и доверьтесь ему так же.
net-renamed-download = Загрузите новый сертификат
net-renamed-open = Открыть { $host }
net-interfaces = Соединения
net-interfaces-hint = Как сервер подключен к домашней сети. После изменения у вас есть две минуты, чтобы сохранить его, иначе оно будет отменено.
net-primary = Основное соединение
net-settings = Настройки…
net-remove = Удалять…
net-remove-title = Удалить { $name }?
net-kind-ethernet = Проводной
net-kind-wifi = Wi-Fi
net-kind-bond = Связь
net-kind-bridge = Мост
net-kind-vlan = VLAN
net-kind-wireguard = WireGuard
net-state-connected = Подключено
net-state-connecting = Подключение
net-state-disconnected = Не подключено
net-state-unavailable = Нет кабеля
net-state-unmanaged = Управляется в другом месте
net-gbps = { $n } Гбит/с
net-mbps = { $n } Мб/с
net-port-of = Часть { $name }
net-ports = порты { $ports }
net-vlan-on = VLAN { $id } на { $parent }
net-auto = Автоматически
net-fixed = Зафиксированный
net-off = Выкл.
net-address = Адрес
net-address-hint = С его префиксом, например 192.168.1.20/24.
net-gateway = шлюз
net-dns = DNS серверы
net-dns-override = Серверы DNS (необязательно)
net-dns-hint = Разделяются запятыми. Пусто: маршрутизатор.
net-auto-hint = Маршрутизатор выдает адрес (DHCP). Зарезервируйте его там, чтобы он оставался прежним.
net-v6-off-hint = Сервер не будет использовать IPv6 в этом соединении.
net-mtu = MTU
net-mtu-hint = Пустой для автоматического. 9000 для больших кадров, если каждое устройство в сети их поддерживает.
net-revert-note = Если после этого панель управления не сможет связаться с сервером, старые настройки вернутся сами собой через две минуты.
net-address-title = Настройки { $name }
net-review-title = Сменить сеть?
net-apply = Применить
net-applied = Применяемый. Сохраните изменения с этой страницы в течение двух минут.
net-bond-add = Используйте два кабеля вместе…
net-bond-title = Используйте кабели вместе ({ $name })
net-bond-mode = Режим
net-bond-active-backup = Аварийное переключение
net-bond-lacp = Агрегация каналов (LACP)
net-bond-balance-alb = Балансировка нагрузки
net-bond-active-backup-hint = По одному кабелю передается трафик; другой берет на себя управление в случае неудачи. Работает с любым переключателем.
net-bond-lacp-hint = Кабели работают вместе, обеспечивая большую пропускную способность. Коммутатор должен поддерживать LACP и быть включенным для этих портов.
net-bond-balance-alb-hint = Распределяет трафик по кабелям без поддержки коммутатора.
net-bond-members = Соединения
net-vlan-add = Добавить VLAN…
net-vlan-title = Добавить виртуальную локальную сеть
net-vlan-parent = Вкл.
net-vlan-id = VLAN ID
net-vlan-id-hint = От 1 до 4094, как установлено на вашем коммутаторе.
net-share-title = Совместное использование с виртуальными машинами и приложениями
net-share-description = Мост в проводном соединении позволяет виртуальным машинам и приложениям иметь собственные адреса в домашней сети.
net-share = Поделитесь сетевым подключением с виртуальными машинами и приложениями
net-share-on = Мост { $name } на { $port }.
net-share-off = Выключенный. Виртуальные машины используют свою собственную частную сеть.
net-share-title-dialog = Поделитесь сетевым подключением?
net-share-confirm = Общая папка
net-share-stop-title = Прекратить общий доступ к сетевому подключению?
net-share-stop = Прекратить делиться
net-pending-title = Сохранить новые настройки сети?
net-pending-body = Изменено: { $what }. Если вы их не сохраните, старые настройки вернутся в { $time }.
net-reconnecting = Повторное подключение к серверу…
net-keep = Держать
net-undo = Отменить
net-kept = Новые сетевые настройки сохраняются.
net-undone = Старые настройки сети вернулись
net-decide-failed = Это не сработало
net-tailscale-title = Достигайте его из любого места с помощью Tailscale
net-tailscale-hint = Установите приложение Tailscale: сервер подключается к вашей хвостовой сети, не открывая порты на маршрутизаторе.
net-tailscale-open = Получить хвостовую чешуйку…
plan-net-interface = Связь
plan-net-fixed = { $address }, шлюз { $gateway }
plan-net-bond = Связь
plan-net-address-from = Берет адрес
plan-net-bridge = Мост
plan-net-bridge-detail = Соединение сервера на { $port } переходит на общий мост ({ $name }).
plan-net-remove = Удаляет
plan-net-ports-back = { $ports } восстанавливают свои связи
plan-net-cuts-off = Это соединение несет в себе панель мониторинга: она прерывается на мгновение, пока вносятся изменения.
plan-net-revert = Если после этого панель мониторинга не сможет связаться с сервером, старые настройки вернутся через { $seconds } секунд.

## VPN
vpn-title = VPN (WireGuard)
vpn-description = Доступ к серверу вдали от дома. Сопряженные компьютеры подключаются автоматически; добавьте сюда телефоны и другие ноутбуки.
vpn-unavailable = Настройки VPN недоступны.
vpn-off = Выкл.
vpn-off-hint = Включите его, чтобы получить доступ к панели управления, общим ресурсам и приложениям из любой точки мира.
vpn-set-up = Настраивать…
vpn-change = Изменять…
vpn-on = Включено в { $endpoint }
vpn-reach-server = Пиры достигают только этого сервера.
vpn-reach-lan = Одноранговые узлы достигают этого сервера и домашней сети ({ $networks }).
vpn-not-running = Не работает
vpn-router = Переадресация порта на вашем роутере
vpn-router-hint = Перенаправьте порт UDP { $port } вашего маршрутизатора на этот сервер, иначе одноранговые узлы не смогут подключиться извне.
vpn-add = Добавьте телефон или ноутбук…
vpn-peer-name = Имя
vpn-peer-name-placeholder = телефон Анны
vpn-add-hint = На следующем экране один раз отображается QR code для приложения WireGuard.
vpn-add-create = Создать
vpn-added-title = Подключите { $name }
vpn-added-scan = В приложении WireGuard добавьте туннель и отсканируйте этот код или импортируйте файл.
vpn-added-once = Этот код содержит закрытый ключ устройства. Это показано только сейчас; сервер его не хранит.
vpn-added-download = Скачать файл
vpn-added-done = Готово
vpn-qr = QR code с конфигурацией WireGuard
vpn-peer-seen = последний раз был здесь { $when }
vpn-peer-never = никогда не подключался
vpn-peer-paired = Сопряженный компьютер
vpn-peer-remove = Удалить
vpn-peer-remove-title = Удалить { $name } из VPN?
vpn-peer-removed = { $name } удален из VPN.
vpn-no-peers = Телефонов и ноутбуков пока нет
vpn-no-peers-hint = Добавьте один, чтобы получить его QR code.
vpn-settings-title = VPN
vpn-settings-save = Сохранить
vpn-settings-saved = VPN настройки сохранены.
vpn-enabled = VPN включен
vpn-endpoint = Интернет-адрес вашего дома
vpn-endpoint-hint = Имя или адрес телефона, например динамическое имя DNS. Он должен достичь вашего маршрутизатора.
vpn-port = Порт
vpn-port-hint = Порт UDP для переадресации на маршрутизаторе. 51820 обычный.
vpn-lan = Доступ к домашней сети также
vpn-lan-hint = Пиры также могут использовать принтер, маршрутизатор и другие устройства дома, а не только этот сервер.
plan-vpn-on = Включено в { $endpoint }:{ $port }
plan-vpn-off = Выключенный; каждый партнер отключается
plan-vpn-lan-yes = Да, через этот сервер
plan-vpn-lan-no = Нет, только этот сервер
net-advanced = Дополнительно
net-rename-confirm = Переименовать
net-share-explain = Проводное соединение сервера перемещается на общий мост, поэтому виртуальные машины и приложения могут напрямую подключаться к домашней сети.
net-share-effect-move = Сервер сохраняет свой адрес; роутер видит то же устройство.
net-share-effect-drop = Приборная панель на мгновение опускается, пока вносятся изменения.
net-share-effect-vms = Виртуальные машины и приложения, настроенные на «домашнюю сеть», получают адреса от вашего маршрутизатора.
vpn-peers = Телефоны и ноутбуки
vpn-peer-remove-button = Удалять…
nav-automation = Автоматизация

## Virtual machines

nav-vms = Виртуальные машины
nav-system-devices = Системные устройства
vms-title = Виртуальные машины
vms-description = { $count ->
    [0]Запустите Windows, Linux и другие системы на этом сервере.
   *[other]{ $running } из { $count } работает
}
vms-machines = Машины
vms-library = ISO библиотека
vms-new = Новая виртуальная машина
vms-unavailable = Виртуальные машины недоступны
vms-no-kvm = Этот сервер не может запускать виртуальные машины
vms-none = Виртуальных машин пока нет
vms-none-hint = Создайте его из образа установщика в библиотеке ISO.
vms-need-pool = Виртуальные машины живут в пуле. Сначала создайте пул.
vms-jobs = В процессе
vms-templates = Шаблоны
vms-templates-hint = Отправные точки для новых виртуальных машин. Шаблоны не могут быть запущены.
vms-autostart-badge = Начинается с сервера
vm-size = { $cpus ->
    [one]1 CPU
   *[other]{ $cpus } процессоров
}· { $memory }
vm-state-running = Работает
vm-state-paused = Приостановлено
vm-state-shuttingDown = Выключение
vm-state-stopped = Выкл.
vm-state-crashed = Разбился
vm-state-unavailable = Недоступно
vm-os-windows11 = Windows 11
vm-os-linux = Linux
vm-os-generic = Другая система
vm-os-windows11-hint = UEFI с Secure Boot, TPM и драйверами VirtIO.
vm-os-linux-hint = Быстрые устройства virtio, поддерживаемые всеми текущими дистрибутивами.
vm-os-generic-hint = Эмулируемые устройства, работающие без дополнительных драйверов
vm-template = Шаблон
vm-back = Вернемся к виртуальным машинам
vm-unavailable = Эта виртуальная машина недоступна
vm-tabs = Виртуальная машина
vm-tab-overview = Обзор
vm-tab-console = Экран
vm-tab-hardware = Аппаратное обеспечение
vm-tab-snapshots = Снимки
vm-tab-backups = Резервные копии
vm-tab-logs = Журналы
vm-tab-settings = Настройки
vm-about = О программе
vm-addresses = Сетевые адреса
vm-no-address = Адрес пока не указан
vm-overview-stopped = Живые цифры появляются во время работы виртуальной машины.
vm-change = Изменять…
vm-remove = Удалить
vm-save = Сохранить
vm-saved = Сохранено
vm-next = Далее
vm-working = Работающий…
vm-used-by = Используется { $vms }
vm-rate = { $rate }/s
vm-plan-vm = Виртуальная машина
vm-name = Имя
vm-name-hint = Строчные буквы, цифры и тире, начинающиеся с буквы.
vm-name-invalid = Используйте строчные буквы, цифры и тире, начиная с буквы.
vm-name-taken = Виртуальная машина с таким именем существует.
vm-pool = Пул
vm-pool-hint = Здесь хранятся диски виртуальной машины, настройки прошивки и TPM, поэтому они включаются в снимки и резервные копии.
vm-deleted = { $name } был удален

## Power

vm-action-start = Запустить
vm-action-shutdown = Выключить
vm-action-reboot = Перезапустить
vm-action-pause = Приостановить
vm-action-resume = Продолжить
vm-action-force-off = Принудительно отключить
vm-action-reset = Сбросить
vm-power-done-start = { $name } начинается
vm-power-done-shutdown = { $name } отключается
vm-power-done-reboot = { $name } перезагружается
vm-power-done-pause = { $name } приостановлен
vm-power-done-resume = { $name } снова работает
vm-power-done-force-off = { $name } был отключен
vm-power-done-reset = { $name } был сброшен
vm-power-failed = { $name } не ответил на это
vm-force-off-title = Принудительно отключить { $name }?
vm-force-off-body = Это все равно, что тянуть за шнур питания. Несохраненная работа в ВМ теряется, а ее файловые системы могут нуждаться в проверке при следующем запуске.

## Live figures

vm-stat-cpu = CPU
vm-stat-cpu-detail = { $count ->
    [one]Из своего виртуального CPU
   *[other]Из своих виртуальных процессоров { $count }
}
vm-stat-memory = Память
vm-stat-memory-detail = Из { $total }
vm-stat-disk = Диск
vm-stat-disk-detail = Чтение { $read }/с · запись { $write }/с
vm-stat-network = Сеть
vm-stat-network-detail = ↓ { $down }/с · ↑ { $up }/с

## Screen

vm-console-idle = Не подключено
vm-console-connecting = Подключение…
vm-console-connected = Подключено
vm-console-closed = Отключено
vm-console-failed = Соединение потеряно
vm-console-off = ВМ выключена
vm-console-lost = Соединение с экраном ВМ было потеряно.
vm-console-stopped = Запустите виртуальную машину, чтобы увидеть ее экран.
vm-console-cad = Ctrl+Alt+Дел
vm-console-fullscreen = Полноэкранный
vm-console-reconnect = Восстановить соединение
vm-console-hint = Экран передается через безопасное соединение приборной панели. Нажмите на него, чтобы ввести; ключи переходят в виртуальную машину, пока вы не нажмете снаружи.

## Hardware

vm-hw-stop-first = Завершите работу виртуальной машины, чтобы сменить ее оборудование. Пока он работает, вы можете изменить привод CD/DVD и память, если она регулируется.
vm-hw-processor = Процессор и память
vm-hw-cpu-value = { $count ->
    [one]1 виртуальный CPU
   *[other]{ $count } виртуальных процессоров
}
vm-hw-topology = Сокет { $sockets } × ядра { $cores } × потоки { $threads }
vm-hw-pinned = закреплено на { $cpus }
vm-hw-balloon-on = Регулируемый, начинается с { $current }
vm-hw-balloon-off = Фиксированный размер
vm-hw-hugepages = Огромные страницы
vm-hw-tpm-on = TPM 2.0
vm-hw-tpm-off = Нет TPM
vm-hw-storage = Диски и приводы
vm-hw-disk-volume = { $id } · { $size }
vm-hw-disk-physical = { $id } · { $model }
vm-hw-disk-used = { $used } используется в бассейне
vm-hw-grow = Расти…
vm-hw-passthrough = Физический диск
vm-hw-cdrom = CD/DVD привод
vm-hw-cdrom-empty = Пустой
vm-hw-cdrom-live = Замена диска во время работы виртуальной машины аналогична замене его на реальном диске.
vm-hw-cdrom-add = Добавить диск
vm-hw-disk-add = Добавить диск
vm-hw-network = Сеть
vm-hw-nic-add = Добавить сетевой адаптер
vm-hw-no-network = Нет сетевого адаптера
vm-hw-mac-auto = MAC выбран автоматически
vm-hw-passthrough-title = Проходные устройства
vm-hw-no-passthrough = Нет устройств PCI или USB.
vm-hw-pci-choose = PCI-устройства…
vm-hw-usb-choose = USB устройства…
vm-hw-rom = ROM { $rom }
vm-hw-folders = Общие папки
vm-hw-folders-hint = Общие ресурсы сервера, которые виртуальная машина может монтировать с помощью virtiofs.
vm-hw-no-folders = Нет общих папок
vm-hw-folder-add = Добавить общую папку
vm-hw-folder-mount = Установить тег { $tag }
vm-hw-read-only = Только чтение
vm-hw-apply = Применить
vm-hw-done = { $name } был изменен
vm-hw-cpu-title = Процессор { $name }
vm-hw-memory-title = Память о { $name }
vm-hw-firmware-title = Прошивка { $name }
vm-hw-disk-resize = Увеличить диск
vm-hw-disk-remove = Удалить этот диск из { $name }?
vm-hw-cdrom-title = CD/DVD привод
vm-hw-cdrom-remove = Удалить этот диск?
vm-hw-nic-title = Сетевой адаптер
vm-hw-nic-remove = Удалить этот сетевой адаптер?
vm-hw-pci-title = PCI-устройства для { $name }
vm-hw-usb-title = Устройства USB для { $name }
vm-hw-folder-remove = Запретить общий доступ к этой папке?
vm-firmware = Прошивка
vm-firmware-bios = BIOS
vm-firmware-uefi = UEFI
vm-firmware-uefiSecureBoot = UEFI с Secure Boot
vm-tpm = TPM 2.0
vm-tpm-hint = Эмулируемый TPM, хранящийся на дисках виртуальной машины. Windows 11 нужен один.
vm-cpu-sockets = Розетки
vm-cpu-cores = Ядра
vm-cpu-threads = Потоков на ядро
vm-cpu-total = { $count ->
    [one]1 виртуальный CPU
   *[other]{ $count } виртуальных процессоров
}
vm-cpu-total-host = { $count ->
    [one]1 виртуальный CPU
   *[other]{ $count } виртуальных процессоров
}{ $host } этого сервера
vm-cpu-invalid = Введите целые числа не менее 1.
vm-cpu-pinning = Прикрепить к процессорам хоста
vm-cpu-pinning-hint = Необязательно: выберите процессоры хоста { $count }, по одному на каждый виртуальный CPU (выбран { $chosen }). Без закрепления сервер планирует их свободно.
vm-cpu-chip = Сердечник { $core }, разъем { $socket }
vm-cpu-unpin = Не прикрепляйте
vm-memory-max = Память (GiB)
vm-memory-host = На этом сервере есть { $total }; { $free } теперь бесплатен.
vm-memory-balloon = Регулируемая память
vm-memory-balloon-hint = Сервер может забрать память, которую виртуальная машина не использует.
vm-memory-current = Начальная память (GiB)
vm-memory-live = Применяется сразу к работающей виртуальной машине.
vm-memory-hugepages = Огромные страницы
vm-memory-hugepages-hint = Быстрая память для требовательных гостей. Зарезервировано, пока работает виртуальная машина; не с регулируемой памятью.
vm-disk-kind = Добрый
vm-disk-kind-volume = Новый виртуальный диск в пуле
vm-disk-kind-physical = Целый физический диск
vm-disk-size = Размер (GiB)
vm-disk-size-hint = Пространство на { $pool } используется только для записи виртуальной машины.
vm-disk-grow-hint = Диски могут только расти. После этого увеличьте раздел внутри виртуальной машины.
vm-disk-format = Формат изображения
vm-disk-format-hint = Используется в пулах btrfs. Пулы ZFS всегда используют том.
vm-format-raw = Сырой (самый быстрый)
vm-format-qcow2 = qcow2
vm-disk-physical = Диск
vm-disk-physical-hint = Виртуальная машина может читать и изменять все на ней.
vm-disk-physical-none = Ни один диск не является свободным: диски в пулах, системный диск и импортированные диски не могут быть переданы виртуальной машине.
vm-disk-bus = Связь
vm-bus-virtio = VirtIO (самый быстрый)
vm-bus-sata = SATA (работает без драйверов)
vm-bus-scsi = VirtIO SCSI
vm-net-mode = Сеть
vm-net-nat = Частная сеть (NAT)
vm-net-lan = Домашняя сеть
vm-net-bridge = Мост
vm-net-lan-on = Домашняя сеть через { $iface }
vm-net-bridge-on = Мост { $bridge }
vm-net-nat-hint = Виртуальная машина выходит в Интернет через сервер. Ничто в домашней сети не может достичь виртуальной машины.
vm-net-lan-hint = Виртуальная машина получает собственный адрес от вашего маршрутизатора. Сам сервер не может связаться с ним таким образом; другие устройства могут.
vm-net-bridge-hint = Виртуальная машина присоединяется к существующему сетевому мосту на сервере.
vm-net-interface = Проводной интерфейс
vm-net-uplink = { $name } (соединение с сервером)
vm-net-bridge-name = Мост
vm-net-model = Сетевая карта
vm-nic-virtio = VirtIO (самый быстрый)
vm-nic-e1000e = Intel e1000e (работает без драйверов)
vm-net-mac = MAC адрес
vm-net-mac-hint = Оставьте пустым, чтобы выбрать один автоматически.
vm-pci-hint = Устройства в одной группе IOMMU могут быть переданы виртуальной машине только вместе, поэтому при выборе одного из них выбирается и его группа. В плане перечислено все, что еще нужно знать.
vm-pci-group = Группа ИОММУ { $id }
vm-pci-no-group = Не в группе IOMMU
vm-pci-rom = Дополнительное ПЗУ (vBIOS)
vm-pci-rom-none = Карта собственная
vm-pci-rom-hint = Некоторым графическим процессорам для запуска на виртуальной машине требуется файл ROM. Загрузите ПЗУ в библиотеку ISO.
pci-kind-gpu = GPU
pci-kind-audio = Аудио
pci-kind-usb = USB контроллер
pci-kind-network = Сеть
pci-kind-storage = Хранилище
pci-kind-bridge = Мост
pci-kind-other = Другой
pci-no-driver = нет водителя
pci-host-use = Это нужно серверу: это { $use }
vm-usb-none = Никакие устройства USB не подключены.
vm-usb-detail = { $id } на порту { $port }
vm-usb-hint = Выбранное устройство сопоставляется по его идентификаторам, поэтому оно следует за виртуальной машиной к любому порту. Виртуальная машина по-прежнему запускается, когда она отключена.
vm-folder-share = Общая папка
vm-folder-tag = Установить тег
vm-folder-tag-hint = В Linux: mount -t virtiofs { $tag } /mnt

## Snapshots and copies

vm-snap-title = { $count ->
    [0]Нет снимков
    [one]1 снимок
   *[other]{ $count } снимки
}
vm-snap-description = Снимок сохраняет диски, настройки встроенного ПО, TPM и конфигурацию в том виде, в каком они есть сейчас.
vm-snap-none = Сделайте снимок, прежде чем пытаться сделать что-то рискованное.
vm-snap-used = Использует { $used }
vm-snap-while-running = Снято во время бега
vm-snap-take = Сделать снимок
vm-snap-take-title = Снимок { $name }
vm-snap-taken = Снимок { $name } сделан
vm-snap-label = Этикетка
vm-snap-label-placeholder = До обновления
vm-snap-running-hint = Виртуальная машина работает: снимок похож на внезапное отключение электроэнергии. Сначала выключите его, чтобы он был чистым.
vm-snap-rollback = Откат назад
vm-snap-rollback-title = Откатить { $name } назад?
vm-snap-rollback-hint = Виртуальная машина возвращается к тому состоянию, которое было на { $when }. Изменения с тех пор теряются.
vm-snap-rollback-later = { $count ->
    [one]Более новый снимок также будет удален.
   *[other]Более новые снимки { $count } также удаляются.
}
vm-snap-rolled-back = { $name } был отменён
vm-snap-delete-title = Удалить этот снимок?
vm-snap-deleted = Снимок удален.
vm-copies-title = Копии
vm-copies-hint = Клон — это новая ВМ с теми же дисками. Шаблон — это отправная точка для новых виртуальных машин.
vm-copies-template-hint = Новые виртуальные машины, созданные на основе этого шаблона, запускаются как его копии.
vm-copies-clone = Клонировать
vm-copies-clone-hint = Новая виртуальная машина с новыми сетевыми адресами и идентификаторами.
vm-copies-clone-button = Клонировать…
vm-copies-clone-title = Клонировать { $name }
vm-copies-template = Сохранить как шаблон
vm-copies-template-row-hint = Копия, которая не запускается, для создания большего количества таких виртуальных машин.
vm-copies-template-button = Сохранить как шаблон
vm-copies-template-title = Шаблон от { $name }
vm-copies-from-template = Новая виртуальная машина из этого шаблона
vm-copies-from-template-hint = Все начинается с дисков и оборудования этого шаблона.
vm-copies-new-vm = Новая виртуальная машина…
vm-copies-as-template = Сделайте это шаблоном
vm-copies-as-template-hint = Шаблоны не запускаются; из них делаются новые ВМ.
vm-copies-done = { $name } был создан
vm-copies-dependents = Сделано из этого: { $vms }
vm-copies-dependents-hint = Они используют общие дисковые блоки, поэтому эту виртуальную машину нельзя удалить, пока она существует.

## Backups

vm-backup-title = Резервные копии
vm-backup-description = Копии дисков виртуальной машины, настроек прошивки, TPM и конфигурации в пуле с SHA-256 для каждого файла.
vm-backup-schedule-off = Нет запланированного резервного копирования
vm-backup-schedule-daily = Каждый день в { $hour } в бассейн «{ $pool }», сохраняя { $keep }.
vm-backup-schedule-weekly = Каждые { $day } в { $hour } в пул «{ $pool }», сохраняя { $keep }.
vm-backup-schedule-hint = Сервер, который в это время был выключен, наверстывает упущенное при запуске.
vm-backup-schedule-title = Запланированное резервное копирование { $name }
vm-backup-schedule-on = Резервное копирование по расписанию
vm-backup-schedule-saved = Расписание сохранено.
vm-backup-frequency = Как часто
vm-backup-daily = Каждый день
vm-backup-weekly = Каждую неделю
vm-backup-weekday = День
vm-backup-hour = Время
vm-backup-keep = Резервные копии, которые нужно сохранить
vm-backup-pool = Пул
vm-backup-pool-hint = Резервные копии передаются в набор данных vm-backups этого пула.
vm-backup-same-pool = Резервные копии в собственном пуле виртуальной машины теряются вместе с этим пулом. Выберите другой пул, если он у вас есть.
vm-backup-physical = Резервное копирование физических дисков, предоставленных виртуальной машине, не выполняется.
vm-backup-now = Резервное копирование сейчас
vm-backup-now-title = Резервное копирование { $name }
vm-backup-started = Резервное копирование { $name }
vm-backup-list = { $count ->
    [0]Нет резервных копий
    [one]1 резервная копия
   *[other]{ $count } резервные копии
}
vm-backup-none = Резервных копий пока нет.
vm-backup-where = В пуле «{ $pool }» · { $size }
vm-backup-incomplete = Неполный
vm-backup-files = { $count ->
    [one]1 файл и его SHA-256
   *[other]Файлы { $count } и их SHA-256
}
vm-backup-restore = Восстановить…
vm-backup-restore-title = Восстановить резервную копию
vm-backup-restore-hint = Восстанавливает виртуальную машину в том виде, в каком она была на { $when }, как новую виртуальную машину.
vm-backup-restore-name-hint = Используйте новое имя или сначала удалите исходную виртуальную машину, чтобы восстановить ее под собственным именем.
vm-backup-restore-started = Восстановление { $name }
vm-backup-delete-title = Удалить эту резервную копию?
vm-backup-deleted = Резервная копия удалена.
vm-job-backup = Резервное копирование { $vm }
vm-job-restore = Восстановление { $vm }

## Settings

vm-settings-start = Начало
vm-settings-autostart = Начните с сервера
vm-settings-autostart-on = Начинается с сервера
vm-settings-autostart-off = Не запускается с сервера
vm-settings-autostart-hint = Виртуальные машины запускаются по порядку: сначала самая низкая, после того как хранилище сервера будет готово.
vm-settings-autostart-detail = Закажите { $order }, затем подождите { $delay } с до следующей виртуальной машины.
vm-settings-start-title = Запуск { $name }
vm-settings-order = Заказ
vm-settings-order-hint = Нижний стартует первым.
vm-settings-delay = Подождите потом (секунд)
vm-settings-delay-hint = Перед запуском следующей виртуальной машины.
vm-settings-about = Об этой виртуальной машине
vm-settings-no-description = Нет описания
vm-settings-description = Описание
vm-settings-description-title = Описание
vm-settings-created = Создано { $when }
vm-settings-is-template = Это шаблон
vm-settings-make-template = Преобразовать в шаблон
vm-settings-is-template-hint = Превратите его обратно в виртуальную машину, чтобы запустить.
vm-settings-make-template-hint = Эта виртуальная машина сама становится шаблоном; ничего не копируется. Он уже не может запуститься, и из него делаются новые ВМ.
vm-settings-template-do = Конвертировать
vm-settings-template-undo = Сделать виртуальную машину
vm-settings-template-do-title = Преобразовать { $name } в шаблон?
vm-settings-template-undo-title = Превратить { $name } обратно в виртуальную машину?
vm-settings-danger = Удалить
vm-settings-delete = Удалить эту виртуальную машину
vm-settings-delete-hint = Его виртуальные диски и снимки удаляются. Отданные ему физические диски не изменяются. Резервные копии сохраняются.
vm-settings-delete-button = Удалить виртуальную машину
vm-settings-delete-title = Удалить { $name }?
vm-logs-empty = Пока ничего не зарегистрировано.
vm-logs-refresh = Обновить

## New VM

vm-create-title = Новая виртуальная машина
vm-create-step = Шаг { $step } из { $count }: { $name }
vm-create-steps = Шаги
vm-create-step-os = Система
vm-create-step-basics = Название и установщик
vm-create-step-cpu = Процессор и память
vm-create-step-storage = Диск
vm-create-step-network = Сеть
vm-create-no-pool = Сначала создайте пул: виртуальные машины живут в пуле.
vm-create-no-library = Сначала добавьте образы установщика в библиотеку ISO или создайте виртуальную машину с пустым диском.
vm-library-open = Откройте библиотеку ISO.
vm-create-iso = Образ установщика
vm-create-no-iso = Нет (пустой диск)
vm-create-iso-hint = Из библиотеки ISO.
vm-iso-downloading-name = { $name } (загрузка)
vm-create-drivers-offer = Windows нужны драйверы VirtIO для быстрых дисков и сети.
vm-create-drivers-download = Загрузите их
vm-create-drivers-downloading = Загрузка драйверов VirtIO в библиотеку. Они подключены как второй диск.
vm-create-drivers-ready = Драйвера VirtIO подключаются как второй диск.
vm-create-more-later = Закрепление, огромные страницы, сквозные и общие папки находятся на вкладке «Оборудование» виртуальной машины, как только она существует.
vm-create-virtio-windows = Windows Программа установки видит диск VirtIO только после загрузки драйвера с диска VirtIO («Загрузить драйвер»).
vm-create-drives = Дисководы CD/DVD: { $isos }
vm-create-review = Создать { $name }?
vm-create-confirm = Создать виртуальную машину
vm-created = { $name } был создан

## ISO library

vm-lib-title = ISO библиотека
vm-lib-setup-title = Настройте библиотеку ISO.
vm-lib-setup-hint = Образы установщика и ПЗУ GPU хранятся в наборе данных в пуле.
vm-lib-need-pool = Сначала создайте пул.
vm-lib-setup = Настраивать
vm-lib-setup-pool-hint = Библиотека — это виртуальная библиотека набора данных в этом пуле.
vm-lib-ready = Библиотека ISO готова.
vm-lib-images = { $count ->
    [0]Образы установщика
    [one]1 образ установщика
   *[other]{ $count } образы установщика
}
vm-lib-description = Хранится в { $dataset }
vm-lib-empty = Библиотека пуста
vm-lib-empty-hint = Загрузите ISO с этого компьютера или загрузите его по его адресу.
vm-lib-upload = Загрузить ISO
vm-lib-download = Скачать
vm-lib-download-title = Загрузите ISO
vm-lib-url = Адрес
vm-lib-file-name = Сохранить как
vm-lib-file-name-hint = Буквы, цифры, точки и тире, заканчивающиеся на .iso.
vm-lib-sha = Ожидается SHA-256 (необязательно)
vm-lib-sha-hint = Со страницы загрузки. Загрузка не удалась, если изображение отличается.
vm-lib-progress = { $received } из { $total }
vm-lib-verifying = Проверка SHA-256…
vm-lib-downloading = Загрузка
vm-lib-failed = Ошибка
vm-lib-uploading = Загрузка: { $sent } из { $total }
vm-lib-uploaded = { $name } добавлен
vm-lib-upload-failed = { $name } не был добавлен
vm-lib-iso-invalid-name = { $name } не является именем файла .iso, которое принимает библиотека.
vm-lib-rom-invalid-name = { $name } не является файлом .rom.
vm-lib-source = От
vm-lib-roms = { $count ->
    [0]GPU ПЗУ
    [one]1 GPU ПЗУ
   *[other]{ $count } GPU ПЗУ
}
vm-lib-roms-hint = Файлы дополнительного ПЗУ (vBIOS) для сквозных графических процессоров, которым требуется один: от 2 KiB до 4 MiB.
vm-lib-roms-empty = Нет файлов ПЗУ
vm-lib-rom-upload = Загрузить ПЗУ
vm-lib-remove-title = Удалить { $name }?
vm-lib-remove-body = Файл будет удален из библиотеки.
vm-lib-remove-failed = Файл не был удален

## System devices

devices-sys-title = Системные устройства
devices-sys-description = Аппаратное обеспечение, которое сервер может предоставить виртуальным машинам
devices-sys-save = Применить при следующем запуске…
devices-sys-save-title = Изменить способ запуска сервера?
devices-sys-saved = Сохранено. Перезапустите сервер, чтобы применить его.
devices-sys-restart = Эти настройки применяются при перезапуске сервера.
devices-sys-status = Виртуализация
devices-sys-iommu-on = IOMMU включен
devices-sys-iommu-off = IOMMU выключен
devices-sys-iommu-on-hint = { $count } группы IOMMU. Устройства можно пропускать.
devices-sys-on = Вкл.
devices-sys-off = Выкл.
devices-sys-cpu = Процессор
devices-sys-kvm-on = Аппаратная виртуализация включена.
devices-sys-iommu-option = Разрешить виртуальным машинам напрямую использовать оборудование этого сервера.
devices-sys-iommu-option-hint = Необходимо предоставить видеокарту или контроллер виртуальной машине. Требуется VT-d (или AMD-Vi) в прошивке.
devices-sys-pci = PCI-устройства
devices-sys-pci-hint = Привяжите устройство к vfio-pci при загрузке, чтобы собственный драйвер сервера никогда не использовал его, что необходимо большинству графических процессоров. Устройства в одной группе связаны между собой.
devices-sys-pci-none = Никакие устройства PCI не могут быть указаны.
devices-sys-group-together = { $count } устройств, объединенных вместе
devices-sys-bind = Привяжите { $name } к vfio-pci при загрузке
devices-sys-usb = USB устройства
devices-sys-usb-hint = Предоставьте отдельные устройства USB виртуальной машине на вкладке «Оборудование». Чтобы создать целый контроллер USB, привяжите его выше.
devices-sys-isolate = CPU изоляция
devices-sys-isolate-hint = Ограничьте работу сервера выбранными процессорами, чтобы закрепленные виртуальные машины работали без помех. Остальное остается на сервере.
devices-sys-isolated = ЦП { $cpus } сохраняются для виртуальных машин; сервер хранит { $left }.
devices-sys-isolated-none = Для виртуальных машин не сохраняются процессоры.
devices-sys-advanced = Дополнительно
devices-sys-acs = переопределение ACS
devices-sys-acs-warning = Разделяет группы IOMMU, которые объединяет правление. Это ослабляет изоляцию между устройствами: виртуальная машина может получить доступ к памяти устройств, находящихся на сервере. Используйте его, только если вы это понимаете и принимаете.
devices-sys-acs-hint = Используйте только тогда, когда устройство, через которое вы хотите пройти, находится в группе с чем-то, что нужно серверу.
devices-sys-acs-unsupported = Недоступно: ядро ​​сервера не включает патч переопределения ACS.

workloads-title = Приложения и виртуальные машины
workloads-summary = { $apps } из { $appsTotal } приложений и { $vms } из { $vmsTotal } запущенных виртуальных машин
overview-vms = Виртуальные машины
overview-vms-summary = { $vms } из { $vmsTotal } работает
weekday-0 = Понедельник
weekday-1 = Вторник
weekday-2 = Среда
weekday-3 = Четверг
weekday-4 = Пятница
weekday-5 = Суббота
weekday-6 = Воскресенье
vm-bus-short-virtio = ВиртИО
vm-bus-short-sata = SATA
vm-bus-short-scsi = VirtIO SCSI

## Progress of VM operations
step-changing = Изменение…
step-start = Начало…
step-shutdown = Просить гостя выключиться…
step-force-off = Выключив его…
step-reboot = Перезапуск…
step-reset = Сброс…
step-pause = Пауза…
step-resume = Возобновление…
step-deleting = Удаление…
step-snapshotting = Делаем снимок…
step-restoring = Возвращаясь к снимку…
step-copying = Копирование…
step-writing = Запись настроек загрузки…
step-signing = Пересборка и подписание образа ядра…
vm-confirm-shutdown = Выключить { $name }?
vm-confirm-reboot = Перезапустить { $name }?
vm-confirm-pause = Приостановить { $name }?
vm-confirm-body = Гостевой системе предлагается сделать это самой, как если бы у нее была нажата кнопка питания.
vms-machines-heading = Машины
vms-library-line = { $count ->
    [one]1 образ установщика
   *[other]{ $count } образы установщика
}· { $free } бесплатно
vm-os-on-pool = { $os } в пуле { $pool }
vm-logs-title = Бревно
vm-logs-hint = Технический журнал службы виртуализации, самый новый последний.
vm-create-choose = Выберите один, чтобы продолжить.
vm-cpu-count = Виртуальные процессоры
vm-cpu-topology = Сокеты, ядра и потоки
vm-settings-stop-first = Сначала выключите виртуальную машину.
vm-settings-delete-type = Введите { $name } для подтверждения.
vm-snap-stop-to-roll-back = Завершите работу виртуальной машины, чтобы вернуться к моментальному снимку.
vm-lib-download-from = Скачать с адреса…
vm-lib-details = Подробности
vm-lib-in-use = Используется { $vms }; сначала удали его оттуда, чтобы удалить его
vm-lib-retry = Повторить попытку
vm-lib-retry-failed = { $name } не удалось загрузить еще раз.
vm-lib-failed-unknown = Загрузка остановилась без причины.
devices-sys-screen-title = Отдать виртуальным машинам собственную графику сервера?
devices-sys-screen-warning = После перезагрузки экран сервера останется черным. Управляйте им только с этой панели управления.
devices-sys-screen-confirm = Все равно привяжи

## Review fixes
vm-pci-console-confirm = Собственный экран сервера остается темным, пока работает эта виртуальная машина.
vm-pci-console-confirm-hint = На выбранном вами устройстве отображается экран сервера. Управляйте сервером с этой панели мониторинга во время работы виртуальной машины.
vms-foreign-title = { $count ->
    [one]ВМ на { $pool } из другого места
   *[other]{ $count } виртуальных машин на { $pool } из другого места
}
vms-foreign-hint = { $vms }. Они не используются, пока вы их не импортируете: { $reason }
vms-foreign-import = Импортировать…
vms-foreign-import-title = Импортировать виртуальные машины на { $pool }?
vms-foreign-imported = Импортированные виртуальные машины
step-importing-vms = Импорт…

smart-intro = Умные пулы позволяют выбирать защиту для каждой папки. Классические бассейны используют одну планировку.
smart-safe = Безопасный
smart-superSafe = Супер безопасно
smart-fast = Быстрый
smart-safe-help = Хранит две копии на разных дисках. Если обе копии исправны, файлы могут пережить сбой одного диска.
smart-superSafe-help = Хранит три копии на разных дисках. Если все копии исправны, файлы могут пережить сбой двух дисков.
smart-fast-help = Никакой защиты. Один вышедший из строя диск может стоить вам каждой папки Fast.
