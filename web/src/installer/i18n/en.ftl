# The installer: its pages, the text installer and the server's own screen.
# Only plain messages with { $name }: the text installer reads them too.

## What is on a disk

holds-nothing = Empty
holds-installer = This installer
holds-server = An installed enzimOS Server
holds-pool = The enzimOS Server pool “{ $name }”
holds-pool-unfinished = An unfinished copy of the pool “{ $name }”
holds-pool-replaced = Files of a disk that used to belong to the pool “{ $name }”
holds-zfs = The ZFS pool “{ $name }” (TrueNAS, Proxmox or similar)
holds-unraid = An Unraid data disk ({ $name })
holds-unraid-encrypted = An encrypted Unraid data disk
holds-unraid-parity = Probably an Unraid parity disk
holds-unraid-flash = The Unraid flash drive of “{ $name }”
holds-proxmox = The Proxmox volume group “{ $name }”
holds-files = Files ({ $name })
holds-files-named = Files: “{ $name }” ({ $kind })
holds-in-use = Something that is in use
holds-smart-pool = Part of a Smart Pool
holds-unknown = Data the installer doesn’t recognise

## Why a disk can’t be used

disk-read-only = This disk is read-only.
disk-silent = This disk isn’t answering. If it’s unused, shut down and disconnect it for faster startup.
disk-in-use = Can’t be used: the installer is using it.
disk-in-smart-pool = Can’t be used: it belongs to a Smart Pool.
disk-same-identity = Can’t be used: another disk reports the same identity, so they can’t be told apart.
disk-no-identity = Can’t be used: it reports no serial number or other identity.
disk-too-small = Can’t be used: it is smaller than 16 GB.

## Erasing

erase-type-serial = To erase this disk, type the end of its serial number: { $word }
erase-type-size = To erase this disk, type its size: { $word }

## Problems with an answer

problem-disk-gone = This disk isn’t there any more. Choose a disk again.
problem-disk-changed = The disk changed since you chose it. Nothing was changed. Choose a disk again.
problem-disk-review = The disk has changed since you checked it. Nothing was erased. Check it again before you install.
problem-pool = First confirm that the whole pool of this disk may be lost.
problem-disk-other = Another disk was chosen in another window. Nothing was changed. Choose a disk again.
problem-busy = Another screen of this server is already installing. Nothing was changed here.
problem-keyboard = This keyboard isn’t known.
problem-name-used = { $name } is already used on your network. Choose another name.
problem-network-outside = { $address } is outside your current network ({ $network }). You may lose access to the server.
network-continue = Continue anyway
problem-name = Use only letters, digits and hyphens, such as “tower”.
problem-address = “{ $value }” can’t be used. Type an address such as 192.168.2.20.
problem-prefix = Type the address with its network length, such as 192.168.2.20/24.
problem-key = First write down the recovery key from the server’s screen.
problem-gateway = The router must be another address in the same network.

## The steps of an installation

step-check = Checking the disk again
step-disk = Preparing the disk
step-encrypt = Encrypting the disk
step-copy = Copying enzimOS Server
step-settings = Saving your settings
step-boot = Making the disk start the server
step-protect = Protecting the disk’s key

## Every page

app = enzimOS Server
title = Install enzimOS Server
next = Next
back = Back
loading = Loading…
step-of = Step { $step } of { $all }
lost = No connection to the server. Trying again…

## Start

start-title = Install enzimOS Server
start-intro = This installs enzimOS Server on one disk of this computer. Nothing is changed before you confirm it.
language = Language
keyboard = Keyboard at the server
other-ways = Other ways to install
way-web = Install from another computer
way-web-about = Open the installer in a browser on your computer or phone.
way-text = Text installer
way-text-about = The same steps without graphics.

## Disk

disk-title = Where should enzimOS Server go?
disk-intro = Choose the disk for the system. Only this disk is changed. Your other disks can become storage later.
disk-serial = Serial number { $serial }
disk-serial-none = No serial number
disk-kind-ssd = SSD
disk-kind-hdd = Hard disk
disk-kind-usb = USB
disk-kind-nvme = NVMe SSD
disk-kind-virtual = Virtual disk
disk-none-title = No disk can be used
disk-none = enzimOS Server needs a disk with at least 16 GB that nothing else is using. Connect one and look again.
disk-none-found = No disks were found. Check the cables and look again.
disk-again = Look for disks again
disk-unusable = These can’t be used

## Erasing

erase-title = This disk isn’t empty
erase-body = Everything on this disk will be lost. This can’t be undone.
erase-on-disk = On the disk: { $holds }
erase-wrong = That doesn’t match. Type { $word }
erase-other = Choose another disk

## Server

server-title = Name and network
server-name = Server name
server-name-hint = You will open the server at https://{ $name }.local
network = Network
network-auto = Automatic
network-auto-about = Your router gives the server its address. This is right for most homes.
network-fixed = Fixed address
network-address = Address
network-address-hint = Such as 192.168.2.20. The length of the network, usually /24, is added by itself.
network-gateway = Router
network-gateway-hint = Such as 192.168.2.1
network-dns = Name servers (DNS)
network-dns-hint = Leave empty to use the router. Put spaces between several.

## Review

review-title = Ready to install
review-disk = Disk
review-erased = Will be erased: { $holds }
review-empty = This disk is empty.
review-name = Server name
review-keyboard = Keyboard
review-key = Encryption
review-key-tpm = The disk is encrypted. The server unlocks it by itself at start.
review-key-typed = After every restart or power cut, someone must be at the server to type the passphrase. The recovery key also works.
review-smart-pool = Before erasing the system disk, finish every Smart Pool disk repair and save your pool keys. The new installation can’t open a pool with a missing disk.
review-pool = This disk belongs to a pool with other disks. If you erase it, count the whole pool as lost, with the files on all its disks.
review-pool-tick = I don’t need that pool any more
review-locked = This disk is encrypted, so the installer can’t tell whether it belongs to a larger pool. If it does, count the whole pool as lost.
review-untouched = Not changed
review-untouched-none = There are no other disks.
review-start-from = From now on this computer starts from this disk.
review-space = Press the space bar to begin.
install = Install
install-erase = Erase disk and install

## Installing

progress-title = Installing enzimOS Server
progress-intro = This takes a few minutes. Don’t switch the computer off.
progress-web = You can close this page. The installation goes on, and the server’s screen shows a new code to come back.
progress-percent = { $percent } %
countdown-title = The installation starts in { $seconds } seconds
countdown-web = Someone at the server can still stop it there.
countdown-screen = Started from another computer: { $who }
stop = Stop

## Finished

done-title = enzimOS Server is installed
done-key-title = Write down the recovery key
done-key-about = It opens the server’s disk if the server can’t do it by itself, for example after a repair. It is shown only once. Keep it away from the server.
done-key-typed = Keep this spare key away from the server. You can use it if you forget the passphrase. It is shown only once.
done-key-web = The recovery key is on the server’s own screen. For your safety it isn’t sent to this page.
done-key-later = Can’t get to the server now? An administrator can make a new key later in the dashboard: Settings, Recovery key.
done-key-later-no-tpm = Write down the spare key at the server before restarting.
done-key-written = I have written down the recovery key
done-key-confirmed = Someone wrote down the recovery key at the server.
done-key-skip = I will make a new key later in the dashboard
done-next-title = What happens next
done-next-medium = Restart. When the screen goes dark, remove any separate installer drive or disc. Leave the system drive connected.
done-next-menu = This computer didn’t remember the new system. Open its start menu right after switching it on (often F8, F11 or F12) and choose “{ $disk }”. If it asks for a file, choose \EFI\BOOT\BOOTX64.EFI.
done-next-secure = A blue screen appears once and says “Verification failed”. That is expected. Press Enter, then any key within 10 seconds. Choose “Enroll key from disk”, “ESP” and ENROLL_THIS_KEY.cer, then “Continue”, “Yes” and “Reboot”. “View key 0” shows the fingerprint, which must be:
done-next-secure-general = A blue screen may appear once and say “Verification failed”. That is expected. Press Enter, then any key within 10 seconds. Choose “Enroll key from disk”, “ESP” and ENROLL_THIS_KEY.cer, then “Continue”, “Yes” and “Reboot”.
done-next-fingerprint = “View key 0” shows the fingerprint, which must be:
done-next-open = Open this address on a computer in your network:
done-next-other = If it doesn’t open, use this one:
done-next-warning = Your browser warns you once, because the server is new. Choose “Advanced”, then “Continue”.
done-next-code = Enter the setup code from the server’s screen and create your administrator account.
done-restart = Restart now
done-off = Switch off
done-restarting = The server is restarting
done-restarting-about = It is ready in a few minutes. Then open this address:
done-switched-off = The server is switched off
done-switched-off-about = Remove any separate installer drive or disc before starting again. Leave the system drive connected.

## Stopped

failed-title = The installation stopped
failed-at = It stopped here: { $step }
failed-unchanged = Nothing was changed on any disk.
failed-disk = The chosen disk may have changed. Check its contents before trying again. No other disk was changed.
failed-changed = The chosen disk was already erased, so it can’t be started from. No other disk was changed.
failed-unfinished = The chosen disk was erased and encrypted, but the new system isn’t finished. No other disk was changed.
failed-key = It opens the disk if this computer starts the unfinished system. Trying again makes a new key. This one is shown only once.
failed-advice = Try again. If it stops at the same place, try another disk or make the installer USB stick again.
failed-again = Try again
failed-log = Show the log
failed-log-hide = Hide the log
failed-log-save = Save the log
failed-log-web = Get the log on another computer
failed-log-lines = The last lines of the log

## The page on another computer

code-title = Enter the code
code-intro = The 6 digits are on the server’s screen.
code-label = Code
code-open = Continue
code-wrong = That code isn’t right.
code-wait = Too many wrong codes. The server’s screen shows a new code in { $seconds } seconds.
session-ended = This page was closed at the server, or opened somewhere else. Enter the new code from the server’s screen to go on.

## The server's own screen

screen-title = Install from another computer
screen-open = Open this address on a computer or phone in the same network:
screen-code = Then enter this code:
screen-warning = Your browser warns you, because this server isn’t known yet. That is expected. Before you continue, compare the certificate’s SHA-256 fingerprint. It begins with:
screen-no-network = No network connection. Connect a network cable. The address appears here by itself.
screen-public = This computer only has a public internet address. For your safety the installer opens only in private networks. Install on this screen instead.
screen-connected = Connected: { $who }
screen-connected-about = The installation is being set up there.
screen-disconnect = Disconnect
screen-again = To open the page again, enter this code:
screen-locked = Too many wrong codes. A new code appears in { $seconds } seconds.
screen-here = Install on this screen instead
screen-page = This page on another computer:
screen-log-ready = Open this address to save the log:

## The text installer

text-keys-choose = ↑ ↓ choose   Enter next   Esc back
text-keys-first = ↑ ↓ choose   Enter next
text-keys-enter = Enter next
text-keys-type = Enter next   Esc back
text-keys-wait = Please wait
text-keys-stop = Esc stop
text-keys-screen = Esc install on this screen instead
text-review-type = Type INSTALL to begin:
text-review-wrong = Type the word INSTALL, or press Esc to go back.
text-type-key = Type YES when you have written down the recovery key:
text-pool-type = Type YES if you don’t need that pool any more:
text-no-graphics = This screen can’t show the graphical installer, so here is the text installer.
text-log-place = The whole log: { $path }

done-next-update = After setup, the server gets the newest version by itself.
disk-encrypt = Encrypt the system disk
disk-plain = Do not encrypt
disk-plain-about = Starts by itself, also after a power cut. Anyone who takes the disk can read the system and any encrypted pool keys on it.
disk-typed = Encrypt with a passphrase
disk-typed-about = After every restart or power cut, someone must type it at the server. This needs a keyboard and a screen there.
disk-risk = The server starts automatically, but anyone who takes the disk can read the system and any encrypted pool keys stored on it.
disk-unavailable = Unavailable · { $symbols }
disk-rule = Use 8 to 128 letters, numbers and symbols from this keyboard, without accents. No space at the start or end.
disk-missing = Characters still needed: { $count }
disk-show = Show
disk-hide = Hide
problem-request = The server refused the request. Check your choices and try again.
disk-passphrase = Passphrase
disk-confirm = Repeat the passphrase
problem-passphrase = Enter the same passphrase twice.

review-usb = We recommend a USB SSD of 32 GB or more. Frequent writes slow down ordinary USB sticks and wear them out.
erase-installer = This erases your installer and makes this USB drive the system drive.
disk-installer-busy = This is the installer drive. Using it as the system drive needs 8 GB of RAM. Choose another drive.
