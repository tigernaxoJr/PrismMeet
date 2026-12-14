param([Parameter(Mandatory)][string]$OutDir)
$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Path $OutDir -Force | Out-Null
$wav = Join-Path $OutDir 'speech.wav'
$pcm = Join-Path $OutDir 'speech-16k.pcm'
Add-Type -AssemblyName System.Speech
$speaker = New-Object System.Speech.Synthesis.SpeechSynthesizer
try {
    $voice = $speaker.GetInstalledVoices() | Where-Object { $_.Enabled -and $_.VoiceInfo.Culture.TwoLetterISOLanguageName -eq 'en' } | Select-Object -First 1
    if (-not $voice) { throw 'No enabled English System.Speech voice was found.' }
    $speaker.SelectVoice($voice.VoiceInfo.Name)
    $speaker.SetOutputToWaveFile($wav)
    $speaker.SpeakSsml(@"
<speak version="1.0" xmlns="http://www.w3.org/2001/10/synthesis" xml:lang="$($voice.VoiceInfo.Culture.Name)">
  The morning train follows the river all the way into town.<break time="260ms"/>
  Open the window a little and listen to the sound of the rain.<break time="300ms"/>
  We can start the meeting as soon as everyone has joined.<break time="220ms"/>
  Please save your notes and leave the draft on my desk.<break time="260ms"/>
  I will call again tomorrow after the afternoon train arrives.
</speak>
"@)
    Write-Output $voice.VoiceInfo.Name
} finally {
    $speaker.Dispose()
}
& ffmpeg -hide_banner -loglevel error -y -i $wav -af 'apad=whole_dur=20' -t 20 -ar 16000 -ac 1 -f s16le $pcm
if ($LASTEXITCODE -ne 0) { throw "ffmpeg failed with exit code $LASTEXITCODE" }
