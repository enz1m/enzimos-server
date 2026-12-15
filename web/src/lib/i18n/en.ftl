# enzimOS Server web UI, English.

app-name = enzimOS Server

## Sign-in and setup

setup-title = Set up this server
setup-intro = Create the administrator account. The setup code is shown on a monitor connected to the server.
setup-code = Setup code
setup-name = User name
setup-name-hint = Lowercase letters, digits, - and _
setup-password = Password
setup-password-hint = At least 12 characters
setup-password-confirm = Repeat the password
setup-submit = Create administrator
setup-passwords-differ = The passwords are different.
login-title = Sign in to { $server }
login-name = User name
login-password = Password
login-submit = Sign in
login-code-title = Enter your authenticator code
login-code-intro = Open your authenticator app and enter the code for { $server }.
login-code = Six-digit code or a recovery code
login-code-submit = Continue
login-back = Back
sign-out = Sign out

## Errors, by API error code

error-wrong-credentials = Wrong name or password.
error-wrong-code = Wrong code.
error-too-many-attempts = Too many attempts. Try again in { $seconds } seconds.
error-sign-in-expired = That took too long. Sign in again.
error-password-too-short = Use at least 12 characters.
error-invalid-name = Use lowercase letters, digits, - and _, starting with a letter.
error-forbidden = That code is not the one on the server's screen.
error-already-set-up = This server already has an administrator. Sign in instead.
error-unreachable = The server is not answering.
error-generic = Something went wrong ({ $code }).

## Navigation

nav-overview = Overview
nav-notifications = Notifications
nav-group-system = System

## Overview

overview-title = Overview
overview-subtitle = { $server } · running for { $uptime }
stat-cpu = Processor
stat-cpu-detail = { $count ->
    [one] 1 core
   *[other] { $count } cores
} · load { $load }
stat-memory = Memory
stat-memory-detail = { $used } of { $total }
stat-network = Network
stat-network-value = ↓ { $down }/s
stat-network-detail = ↑ { $up }/s sent
stat-uptime = Running for
disks-title = Disks
disks-description = Every disk in this server and what SMART reports about it.
disks-empty = No disks found.
disks-unavailable = Disk details are not available right now.
disk-subtitle = { $device } · { $size } { $transport } { $kind }{ $temperature ->
    [none] {""}
   *[other] {" "}· { $temperature } °C
}
disk-kind-hdd = hard disk
disk-kind-ssd = SSD
health-good = Healthy
health-attention = Needs attention
health-failing = Failing
health-unknown = No SMART data
notifications-title = Notifications
notifications-empty = Nothing new. Disk warnings and other events appear here.
notifications-mark-read = Mark all as read
notification-unread = Unread

## Durations

uptime-days = { $days ->
    [one] 1 day
   *[other] { $days } days
}, { $hours ->
    [one] 1 hour
   *[other] { $hours } hours
}
uptime-hours = { $hours ->
    [one] 1 hour
   *[other] { $hours } hours
}, { $minutes } min
uptime-minutes = { $minutes } min
