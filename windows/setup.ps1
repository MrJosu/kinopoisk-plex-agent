# Кинопоиск для Plex: настройка и запуск на Windows.
# Запуск: двойной щелчок по start.cmd. Права администратора не нужны
# (кроме установки Docker Desktop: её делает winget и сам спрашивает разрешение).
# Скрипт можно запускать повторно: ничего не перетирается, уже работающее не запускается второй раз.
Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'
try { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8 } catch { }

$Port = 8485
$HealthUrl = "http://127.0.0.1:$Port/healthz"
$PageUrl = "http://127.0.0.1:$Port/"
$DataDir = Join-Path $env:LOCALAPPDATA 'KinopoiskPlexAgent'
$EnvFile = Join-Path $DataDir 'agent.env'
$SettingsFile = Join-Path $DataDir 'settings.json'
$ComposeFile = Join-Path $DataDir 'docker-compose.yml'
# Рядом с docker-compose.yml: ключ для контейнера (подключён через env_file; docker compose читает этот файл и сам).
$DockerEnvFile = Join-Path $DataDir '.env'
# Какой режим был в прошлый раз (docker или file) и что ключ уже спрашивали и пропустили.
$ModeFile = Join-Path $DataDir 'mode.txt'
$SkippedFile = Join-Path $DataDir 'key-skipped.txt'
$VolumeName = 'kp-data'
$ExeName = 'kinopoisk-plex-agent.exe'

function Say([string]$Text) { Write-Host $Text }

function Ask([string]$Question, [string]$Default) {
    $answer = Read-Host $Question
    if ([string]::IsNullOrWhiteSpace($answer)) { return $Default }
    return $answer.Trim()
}

function Ask-Yes([string]$Question) {
    $answer = Read-Host "$Question (да/нет)"
    return ($answer.Trim().ToLower() -in @('да', 'д', 'y', 'yes'))
}

# Отвечает ли Docker (установленный, но не запущенный Docker Desktop не отвечает).
function Test-DockerAlive {
    if (-not (Get-Command docker -ErrorAction SilentlyContinue)) { return $false }
    $saved = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        & docker info *> $null
        return ($LASTEXITCODE -eq 0)
    } catch {
        return $false
    } finally {
        $ErrorActionPreference = $saved
    }
}

function Test-Healthy {
    try {
        $r = Invoke-WebRequest -Uri $HealthUrl -UseBasicParsing -TimeoutSec 3
        return ($r.StatusCode -eq 200)
    } catch {
        return $false
    }
}

# Файл с ключом читает только его владелец (текущий пользователь).
function Protect-File([string]$Path) {
    try {
        $me = [System.Security.Principal.WindowsIdentity]::GetCurrent().Name
        $acl = Get-Acl -LiteralPath $Path
        $acl.SetAccessRuleProtection($true, $false)
        foreach ($rule in @($acl.Access)) { [void]$acl.RemoveAccessRule($rule) }
        $full = [System.Security.AccessControl.FileSystemRights]::FullControl
        $allow = [System.Security.AccessControl.AccessControlType]::Allow
        $acl.AddAccessRule((New-Object System.Security.AccessControl.FileSystemAccessRule($me, $full, $allow)))
        Set-Acl -LiteralPath $Path -AclObject $acl
        return $true
    } catch {
        return $false
    }
}

# Ограничить доступ к файлу с ключом и сказать, если не вышло.
function Protect-Key-File([string]$Path) {
    if (-not (Protect-File $Path)) {
        Say "Не удалось ограничить доступ к файлу ${Path}: он лежит в вашей папке пользователя, не давайте его никому."
    }
}

# Ключ из файла (строка KP_API_KEY=...); пусто, если файла или строки нет. На экран не выводится.
function Read-KeyFrom([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) { return '' }
    foreach ($line in Get-Content -LiteralPath $Path -Encoding UTF8) {
        if ($line -match '^\s*KP_API_KEY=(.*)$') { return $Matches[1].Trim() }
    }
    return ''
}

# Ключ, сохранённый скриптом: agent.env.
function Read-SavedKey { return (Read-KeyFrom $EnvFile) }

# Режим прошлого запуска: 'docker', 'file' или пусто.
function Read-LastMode {
    if (-not (Test-Path -LiteralPath $ModeFile)) { return '' }
    try {
        $text = ([System.IO.File]::ReadAllText($ModeFile)).Trim().ToLower()
        if ($text -in @('docker', 'file')) { return $text }
    } catch { }
    return ''
}

function Save-Mode([string]$Mode) {
    try { [System.IO.File]::WriteAllText($ModeFile, "$Mode`n", (New-Object System.Text.UTF8Encoding($false))) } catch { }
}

# Есть ли у Docker том с данными (настройки, журнал и кэш режима Docker лежат в нём, а не в папке данных).
function Test-DockerVolume {
    if (-not (Test-DockerAlive)) { return $false }
    $saved = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        & docker volume inspect $VolumeName *> $null
        return ($LASTEXITCODE -eq 0)
    } catch {
        return $false
    } finally {
        $ErrorActionPreference = $saved
    }
}

# Есть ли данные режима «готовый файл»: он хранит настройки и журнал прямо в папке данных.
function Test-FileModeData {
    return ((Test-Path -LiteralPath $SettingsFile) -or (Test-Path -LiteralPath (Join-Path $DataDir 'journal.jsonl')))
}

# Для режима Docker: ключ из agent.env кладётся и в .env рядом с docker-compose.yml, чтобы обычное
# `docker compose pull && docker compose up -d` не пересоздавало контейнер с пустым ключом. Уже сохранённый
# в .env ключ не трогается; если .env есть, а ключа в нём нет, строка дописывается, остальное остаётся как было.
function Initialize-DockerEnv {
    $have = Read-KeyFrom $DockerEnvFile
    if ($have -ne '') { return }
    $key = Read-SavedKey
    $utf8 = New-Object System.Text.UTF8Encoding($false)
    if (Test-Path -LiteralPath $DockerEnvFile) {
        if ($key -eq '') { return }
        $old = [System.IO.File]::ReadAllText($DockerEnvFile)
        $glue = ''
        if ($old.Length -gt 0 -and -not $old.EndsWith("`n")) { $glue = "`n" }
        [System.IO.File]::AppendAllText($DockerEnvFile, "${glue}KP_API_KEY=$key`n", $utf8)
        Protect-Key-File $DockerEnvFile
    } else {
        $text = ''
        if ($key -ne '') { $text = "KP_API_KEY=$key`n" }
        [System.IO.File]::WriteAllText($DockerEnvFile, $text, $utf8)
        if ($key -ne '') { Protect-Key-File $DockerEnvFile } else { [void](Protect-File $DockerEnvFile) }
    }
}

function Open-Page {
    Say ''
    Say "Страница: $PageUrl"
    Say 'Вход: admin / admin. Смените пароль на странице: Настройки -> Вход.'
    Say "Адреса для Plex: http://<адрес этого компьютера>:$Port/movie и http://<адрес этого компьютера>:$Port/tv"
    Say 'Если Windows спросит про доступ к сети, разрешите частные сети: иначе Plex на другом устройстве не достучится.'
    try { Start-Process $PageUrl } catch { }
}

# $Proc — запущенный файл (в режиме Docker его нет). Вернёт true, когда сервис ответил.
function Wait-Healthy($Proc) {
    Say 'Жду, пока сервис ответит (до 60 секунд)...'
    $deadline = (Get-Date).AddSeconds(60)
    while ((Get-Date) -lt $deadline) {
        if (Test-Healthy) { return $true }
        if ($null -ne $Proc -and $Proc.HasExited) {
            Say "Программа закрылась, не дождавшись ответа (код выхода: $($Proc.ExitCode)). Чаще всего порт $Port уже занят другой программой: закройте её или остановите прежний запуск."
            return $false
        }
        Start-Sleep -Seconds 2
    }
    return $false
}

try {
    Say 'Кинопоиск для Plex: настройка'
    Say ''

    # 1. Docker или готовый файл (по умолчанию — как в прошлый раз)
    $lastMode = Read-LastMode
    $mode = 'file'
    if (Test-DockerAlive) {
        $default = '1'
        if ($lastMode -eq 'file') { $default = '2' }
        $choice = Ask "Запустить в Docker или готовым файлом? (1 - Docker, 2 - готовым файлом) [$default]" $default
        if ($choice -ne '2') { $mode = 'docker' }
    } elseif (Get-Command docker -ErrorAction SilentlyContinue) {
        Say 'Docker установлен, но не отвечает (возможно, Docker Desktop не запущен).'
        $choice = Ask 'Что делать? (1 - я запущу Docker Desktop и запущу скрипт снова, 2 - продолжить готовым файлом) [1]' '1'
        if ($choice -ne '2') {
            Say 'Запустите Docker Desktop, дождитесь, пока он будет готов, и запустите этот скрипт снова.'
            exit 0
        }
        Say 'Продолжаем готовым файлом.'
    } else {
        Say 'Docker не найден.'
        if (Ask-Yes 'Установить Docker Desktop (через winget; Windows спросит разрешение)?') {
            if (-not (Get-Command winget -ErrorAction SilentlyContinue)) {
                Say 'winget не найден. Установите Docker Desktop вручную с docker.com и запустите скрипт снова.'
                exit 1
            }
            & winget install -e --id Docker.DockerDesktop
            if ($LASTEXITCODE -ne 0) {
                Say "winget завершился с кодом ${LASTEXITCODE}: Docker Desktop, возможно, не установлен. Установите его вручную с docker.com и запустите скрипт снова."
                exit 1
            }
            Say ''
            Say 'Готово. Перезагрузите компьютер, дождитесь запуска Docker Desktop и запустите этот скрипт снова.'
            exit 0
        }
        Say 'Продолжаем готовым файлом.'
    }

    # У каждого режима свои данные: Docker держит их в томе, готовый файл — в папке данных. Поменяли режим —
    # скажем, что прежние настройки и журнал остались там.
    if ($mode -ne $lastMode) {
        if ($mode -eq 'docker' -and (Test-FileModeData)) {
            Say "В папке $DataDir лежат настройки и журнал запуска готовым файлом. Docker их не увидит: у него свои данные (том $VolumeName), настройки и журнал начнутся заново."
            if (-not (Ask-Yes 'Всё равно запустить в Docker?')) {
                Say 'Ничего не меняю. Запустите скрипт снова и выберите готовый файл.'
                exit 0
            }
        } elseif ($mode -eq 'file' -and $lastMode -eq 'docker' -and -not (Test-DockerAlive)) {
            Say "Настройки и журнал, сохранённые в режиме Docker, лежат в томе ${VolumeName}: готовый файл их не увидит и будет работать с тем, что есть в $DataDir."
            if (-not (Ask-Yes 'Всё равно запустить готовым файлом?')) {
                Say 'Ничего не меняю. Запустите Docker Desktop, дождитесь, пока он будет готов, и запустите скрипт снова.'
                exit 0
            }
        } elseif ($mode -eq 'file' -and (Test-DockerVolume)) {
            Say "Настройки и журнал, сохранённые в режиме Docker, лежат в томе ${VolumeName}: готовый файл их не увидит и будет работать с тем, что есть в $DataDir."
            if (-not (Ask-Yes 'Всё равно запустить готовым файлом?')) {
                Say 'Ничего не меняю. Запустите скрипт снова и выберите Docker.'
                exit 0
            }
        }
    }

    $exe = Join-Path $PSScriptRoot $ExeName
    if ($mode -eq 'file' -and -not (Test-Path -LiteralPath $exe)) {
        Say "Рядом со скриптом нет файла $ExeName. Распакуйте весь архив kinopoisk-plex-agent-windows.zip в одну папку и запустите снова."
        exit 1
    }

    # 2. Папка данных
    if (-not (Test-Path -LiteralPath $DataDir)) {
        [void](New-Item -ItemType Directory -Path $DataDir)
        Say "Создана папка данных: $DataDir"
    } else {
        Say "Папка данных: $DataDir"
    }

    # 3. Ключ. Сохранённый (agent.env или .env) и «спросили, пропустили» повторно не спрашиваются; в режиме Docker
    # настройки лежат в томе, поэтому о пропуске помним сами, файлом key-skipped.txt.
    if ((Read-SavedKey) -ne '' -or (Read-KeyFrom $DockerEnvFile) -ne '') {
        Say 'Ключ уже сохранён, повторно не спрашиваю.'
    } elseif ((Test-Path -LiteralPath $SettingsFile) -or (Test-Path -LiteralPath $SkippedFile)) {
        Say 'Ключ, если нужно, задайте на странице (Настройки -> Ключ Кинопоиска): скрипт его уже спрашивал.'
    } else {
        Say 'Нужен ключ Кинопоиска (бесплатный: https://kinopoiskapiunofficial.tech/).'
        $secure = Read-Host 'Вставьте ключ (ввод скрыт; пустой ввод - введёте на странице)' -AsSecureString
        $bstr = [System.Runtime.InteropServices.Marshal]::SecureStringToBSTR($secure)
        try { $plain = [System.Runtime.InteropServices.Marshal]::PtrToStringBSTR($bstr).Trim() }
        finally { [System.Runtime.InteropServices.Marshal]::ZeroFreeBSTR($bstr) }
        if ($plain -eq '') {
            Say 'Хорошо, введёте ключ на странице: Настройки -> Ключ Кинопоиска. Скрипт больше не будет об этом спрашивать.'
            try { [System.IO.File]::WriteAllText($SkippedFile, "ключ пропущен`n", (New-Object System.Text.UTF8Encoding($false))) } catch { }
        } else {
            [System.IO.File]::WriteAllText($EnvFile, "KP_API_KEY=$plain`n", (New-Object System.Text.UTF8Encoding($false)))
            if (Protect-File $EnvFile) {
                Say "Ключ сохранён в $EnvFile (читать его может только ваш пользователь)."
            } else {
                Say "Ключ сохранён в $EnvFile. Не удалось ограничить доступ к файлу: он лежит в вашей папке пользователя, не давайте его никому."
            }
        }
        $plain = $null
    }
    if ($mode -eq 'docker') { Initialize-DockerEnv }

    # Уже работает? Второй раз не запускаем.
    if (Test-Healthy) {
        Say 'Сервис уже запущен.'
        Open-Page
        exit 0
    }

    # 4. Запуск. Ключ идёт через окружение запускаемого процесса (в режиме Docker — через .env), не через командную строку.
    $proc = $null
    $savedKey = Read-SavedKey
    try {
        if ($mode -eq 'file') {
            $env:KP_PORT = "$Port"
            if ($savedKey -ne '') { $env:KP_API_KEY = $savedKey }
            $env:KP_DATA = $DataDir
            Say "Запускаю $ExeName в отдельном окне. Закроете окно - сервис остановится."
            $proc = Start-Process -FilePath $exe -WorkingDirectory $DataDir -PassThru
        } else {
            if (-not (Test-Path -LiteralPath $ComposeFile)) {
                $compose = @'
# Создано скриптом настройки. Ключ берётся из файла .env рядом (его пишет скрипт) или вводится на странице.
services:
  kinopoisk-plex-agent:
    image: ghcr.io/mrjosu/kinopoisk-plex-agent:latest
    container_name: kinopoisk-plex-agent
    ports:
      - "8485:8485"
    volumes:
      - kp-data:/config
    restart: unless-stopped
    env_file:
      - .env

volumes:
  kp-data:
    name: kp-data
'@
                [System.IO.File]::WriteAllText($ComposeFile, ($compose -replace "`r`n", "`n") + "`n", (New-Object System.Text.UTF8Encoding($false)))
                Say "Записан $ComposeFile"
            } elseif (-not (Select-String -LiteralPath $ComposeFile -Pattern 'env_file' -Quiet)) {
                # docker-compose.yml от прежней версии скрипта брал ключ из `${KP_API_KEY:-}`; docker compose подставляет
                # это значение и из .env рядом, так что файл остаётся как есть, а ключ из agent.env уже лежит в .env
                Say "Существующий $ComposeFile не меняю: ключ в него подставляется из .env рядом, а ключ из agent.env туда уже записан."
            }
            Say 'Запускаю контейнер (docker compose up -d)...'
            & docker compose -f $ComposeFile up -d
            if ($LASTEXITCODE -ne 0) { throw 'docker compose завершился с ошибкой.' }
        }
        Save-Mode $mode
    } finally {
        Remove-Item Env:\KP_API_KEY -ErrorAction SilentlyContinue
        Remove-Item Env:\KP_DATA -ErrorAction SilentlyContinue
        Remove-Item Env:\KP_PORT -ErrorAction SilentlyContinue
    }

    # 5. Ждём ответа и открываем страницу
    if (Wait-Healthy $proc) {
        Say 'Готово, сервис отвечает.'
        Open-Page
    } elseif ($null -ne $proc -and $proc.HasExited) {
        exit 1
    } else {
        Say 'Сервис не ответил за 60 секунд. Посмотрите окно сервиса (или docker logs kinopoisk-plex-agent).'
        Open-Page
    }
} catch {
    Say ''
    Say "Не получилось: $($_.Exception.Message)"
    exit 1
}
