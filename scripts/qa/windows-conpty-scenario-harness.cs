using System;
using System.Collections;
using System.Collections.Generic;
using System.ComponentModel;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using System.Threading;
using Microsoft.Win32.SafeHandles;

internal static class WindowsConptyScenarioHarness
{
    private const int ObserverFailureExitCode = 125;
    private static readonly UTF8Encoding StrictUtf8 = new UTF8Encoding(false, true);

    private static int Main(string[] args)
    {
        Options options;
        try
        {
            options = Options.Parse(args);
        }
        catch (Exception error)
        {
            Console.Error.WriteLine("conpty argument error: " + error.Message);
            return ObserverFailureExitCode;
        }

        Evidence evidence = new Evidence(options);
        int exitCode = ObserverFailureExitCode;
        try
        {
            new ScenarioRunner(options, evidence).Run();
            evidence.Status = "success";
            exitCode = 0;
        }
        catch (Exception error)
        {
            evidence.Status = "failed";
            evidence.ObserverError = error.Message;
            Console.Error.WriteLine("conpty observer failure: " + error.Message);
        }

        evidence.FinishedAtUtc = Timestamp();
        try
        {
            EvidenceWriter.Write(options.EvidencePath, evidence);
        }
        catch (Exception error)
        {
            Console.Error.WriteLine("conpty evidence failure: " + error.Message);
            exitCode = ObserverFailureExitCode;
        }

        return exitCode;
    }

    internal static string Timestamp()
    {
        return DateTime.UtcNow.ToString("o", CultureInfo.InvariantCulture);
    }

    private sealed class Options
    {
        internal string Executable;
        internal string WorkingDirectory;
        internal string ScenarioPath;
        internal string CapturePath;
        internal string EvidencePath;
        internal string EnvironmentMode = "inherit";
        internal string EnvironmentPath;
        internal int InitialColumns = 80;
        internal int InitialRows = 24;
        internal int MaximumWatchdogMs = 30000;
        internal int TestInputWriteDelayMs;
        internal int TestCaptureFailAfterBytes = -1;
        internal int TestCloseDelayMs;
        internal string TestLaunchFailureStage;
        internal string TestReleasePinMarker;
        internal int TestReleaseHoldMs;
        internal readonly List<string> Arguments = new List<string>();
        internal readonly HashSet<string> AllowedEnvironment = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        internal readonly SortedDictionary<string, string> EnvironmentOverrides =
            new SortedDictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        internal List<ScenarioStep> Steps;

        internal static Options Parse(string[] args)
        {
            Options options = new Options();
            int index = 0;
            while (index < args.Length)
            {
                string argument = args[index++];
                switch (argument)
                {
                    case "--executable":
                        options.Executable = RequireValue(args, ref index, argument);
                        break;
                    case "--working-directory":
                        options.WorkingDirectory = RequireValue(args, ref index, argument);
                        break;
                    case "--scenario":
                        options.ScenarioPath = RequireValue(args, ref index, argument);
                        break;
                    case "--capture":
                        options.CapturePath = RequireValue(args, ref index, argument);
                        break;
                    case "--evidence":
                        options.EvidencePath = RequireValue(args, ref index, argument);
                        break;
                    case "--environment":
                        options.EnvironmentMode = RequireValue(args, ref index, argument).ToLowerInvariant();
                        break;
                    case "--environment-file":
                        options.EnvironmentPath = RequireValue(args, ref index, argument);
                        break;
                    case "--allow-environment":
                        string name = RequireValue(args, ref index, argument);
                        ValidateEnvironmentName(name);
                        if (!options.AllowedEnvironment.Add(name))
                        {
                            throw new ArgumentException("duplicate --allow-environment name: " + name);
                        }

                        break;
                    case "--argument-base64":
                        string decodedArgument = DecodeUtf8(RequireValue(args, ref index, argument), "argument");
                        if (decodedArgument.IndexOf('\0') >= 0)
                        {
                            throw new ArgumentException("arguments cannot contain NUL");
                        }

                        options.Arguments.Add(decodedArgument);
                        break;
                    case "--initial-columns":
                        options.InitialColumns = ParseDimension(RequireValue(args, ref index, argument), argument);
                        break;
                    case "--initial-rows":
                        options.InitialRows = ParseDimension(RequireValue(args, ref index, argument), argument);
                        break;
                    case "--maximum-watchdog-ms":
                        options.MaximumWatchdogMs = ParsePositiveInt(RequireValue(args, ref index, argument), argument);
                        break;
                    case "--test-input-write-delay-ms":
                        options.TestInputWriteDelayMs = ParsePositiveInt(RequireValue(args, ref index, argument), argument);
                        break;
                    case "--test-capture-fail-after-bytes":
                        options.TestCaptureFailAfterBytes = ParsePositiveInt(RequireValue(args, ref index, argument), argument);
                        break;
                    case "--test-close-delay-ms":
                        options.TestCloseDelayMs = ParsePositiveInt(RequireValue(args, ref index, argument), argument);
                        break;
                    case "--test-launch-failure-stage":
                        options.TestLaunchFailureStage = RequireValue(args, ref index, argument);
                        break;
                    case "--test-release-pin-marker":
                        options.TestReleasePinMarker = RequireValue(args, ref index, argument);
                        break;
                    case "--test-release-hold-ms":
                        options.TestReleaseHoldMs = ParsePositiveInt(RequireValue(args, ref index, argument), argument);
                        break;
                    default:
                        throw new ArgumentException("unknown option: " + argument);
                }
            }

            RequireNonEmpty(options.Executable, "--executable");
            RequireNonEmpty(options.WorkingDirectory, "--working-directory");
            RequireNonEmpty(options.ScenarioPath, "--scenario");
            RequireNonEmpty(options.CapturePath, "--capture");
            RequireNonEmpty(options.EvidencePath, "--evidence");
            if (options.EnvironmentMode != "inherit" && options.EnvironmentMode != "clear")
            {
                throw new ArgumentException("--environment must be inherit or clear");
            }

            if (!string.IsNullOrEmpty(options.TestLaunchFailureStage) &&
                options.TestLaunchFailureStage != "post-create" &&
                options.TestLaunchFailureStage != "detach-dispose" &&
                options.TestLaunchFailureStage != "pre-assign" &&
                options.TestLaunchFailureStage != "assign" &&
                options.TestLaunchFailureStage != "resume")
            {
                throw new ArgumentException("invalid --test-launch-failure-stage");
            }

            if (string.IsNullOrEmpty(options.TestReleasePinMarker) != (options.TestReleaseHoldMs == 0))
            {
                throw new ArgumentException(
                    "--test-release-pin-marker and --test-release-hold-ms must be specified together");
            }

            if (!string.IsNullOrEmpty(options.TestReleasePinMarker) && !Path.IsPathRooted(options.TestReleasePinMarker))
            {
                throw new ArgumentException("--test-release-pin-marker must be an absolute path");
            }

            if (!Path.IsPathRooted(options.Executable))
            {
                throw new ArgumentException("--executable must be an absolute path");
            }

            options.Executable = Path.GetFullPath(options.Executable);
            options.WorkingDirectory = Path.GetFullPath(options.WorkingDirectory);
            options.ScenarioPath = Path.GetFullPath(options.ScenarioPath);
            options.CapturePath = Path.GetFullPath(options.CapturePath);
            options.EvidencePath = Path.GetFullPath(options.EvidencePath);
            if (!string.IsNullOrEmpty(options.TestReleasePinMarker))
            {
                options.TestReleasePinMarker = Path.GetFullPath(options.TestReleasePinMarker);
            }
            if (!File.Exists(options.Executable))
            {
                throw new ArgumentException("executable does not exist: " + options.Executable);
            }

            if (!Directory.Exists(options.WorkingDirectory))
            {
                throw new ArgumentException("working directory does not exist: " + options.WorkingDirectory);
            }

            if (!File.Exists(options.ScenarioPath))
            {
                throw new ArgumentException("scenario does not exist: " + options.ScenarioPath);
            }

            if (File.Exists(options.CapturePath) || Directory.Exists(options.CapturePath))
            {
                throw new ArgumentException("refusing to overwrite capture path: " + options.CapturePath);
            }

            if (File.Exists(options.EvidencePath) || Directory.Exists(options.EvidencePath))
            {
                throw new ArgumentException("refusing to overwrite evidence path: " + options.EvidencePath);
            }

            RequireExistingParent(options.CapturePath, "capture");
            RequireExistingParent(options.EvidencePath, "evidence");
            if (string.Equals(options.CapturePath, options.EvidencePath, StringComparison.OrdinalIgnoreCase))
            {
                throw new ArgumentException("capture and evidence paths must differ");
            }

            EnvironmentFile.Load(options);
            options.Steps = ScenarioFile.Load(options);
            return options;
        }

        private static string RequireValue(string[] args, ref int index, string option)
        {
            if (index >= args.Length)
            {
                throw new ArgumentException(option + " requires a value");
            }

            return args[index++];
        }

        private static void RequireNonEmpty(string value, string option)
        {
            if (string.IsNullOrEmpty(value))
            {
                throw new ArgumentException(option + " is required");
            }
        }

        private static void RequireExistingParent(string path, string label)
        {
            string parent = Path.GetDirectoryName(path);
            if (string.IsNullOrEmpty(parent) || !Directory.Exists(parent))
            {
                throw new ArgumentException(label + " parent directory does not exist: " + parent);
            }
        }

        private static int ParseDimension(string value, string option)
        {
            int parsed = ParsePositiveInt(value, option);
            if (parsed > short.MaxValue)
            {
                throw new ArgumentException(option + " must not exceed " + short.MaxValue.ToString(CultureInfo.InvariantCulture));
            }

            return parsed;
        }
    }

    private static class EnvironmentFile
    {
        internal static void Load(Options options)
        {
            if (string.IsNullOrEmpty(options.EnvironmentPath))
            {
                if (options.AllowedEnvironment.Count != 0)
                {
                    throw new ArgumentException("--allow-environment requires --environment-file");
                }

                return;
            }

            options.EnvironmentPath = Path.GetFullPath(options.EnvironmentPath);
            string[] lines = ReadStrictLines(options.EnvironmentPath, "COLAY_CONPTY_ENV_V1");
            for (int index = 1; index < lines.Length; index++)
            {
                string[] fields = SplitExact(lines[index], 2, "environment line " + (index + 1).ToString(CultureInfo.InvariantCulture));
                ValidateEnvironmentName(fields[0]);
                if (!options.AllowedEnvironment.Contains(fields[0]))
                {
                    throw new ArgumentException("environment name is not allowlisted: " + fields[0]);
                }

                string value = DecodeUtf8(fields[1], "environment value");
                if (value.IndexOf('\0') >= 0)
                {
                    throw new ArgumentException("environment values cannot contain NUL");
                }

                if (options.EnvironmentOverrides.ContainsKey(fields[0]))
                {
                    throw new ArgumentException("duplicate environment name: " + fields[0]);
                }

                options.EnvironmentOverrides.Add(fields[0], value);
            }

            if (options.EnvironmentOverrides.Count != options.AllowedEnvironment.Count)
            {
                throw new ArgumentException("every --allow-environment name must appear exactly once in the environment file");
            }
        }
    }

    private enum StepKind
    {
        WaitOutputUtf8,
        WaitPath,
        WriteUtf8,
        WriteBase64,
        Resize,
        CreateReleaseFile,
        AssertAlive,
        WaitExit
    }

    private sealed class ScenarioStep
    {
        internal StepKind Kind;
        internal int WatchdogMs;
        internal byte[] Bytes;
        internal string Text;
        internal string Path;
        internal int Columns;
        internal int Rows;
        internal uint ExpectedExitCode;
    }

    private static class ScenarioFile
    {
        private const int MaximumPayloadBytes = 1024 * 1024;

        internal static List<ScenarioStep> Load(Options options)
        {
            string[] lines = ReadStrictLines(options.ScenarioPath, "COLAY_CONPTY_SCENARIO_V1");
            List<ScenarioStep> steps = new List<ScenarioStep>();
            int waitExitCount = 0;
            for (int index = 1; index < lines.Length; index++)
            {
                string label = "scenario line " + (index + 1).ToString(CultureInfo.InvariantCulture);
                string[] fields = lines[index].Split(new[] { '\t' }, StringSplitOptions.None);
                ScenarioStep step = new ScenarioStep();
                switch (fields[0])
                {
                    case "WAIT_OUTPUT_UTF8":
                        RequireFieldCount(fields, 3, label);
                        step.Kind = StepKind.WaitOutputUtf8;
                        step.WatchdogMs = ParseWatchdog(fields[1], options, label);
                        step.Text = DecodeUtf8(fields[2], label + " token");
                        if (step.Text.Length == 0)
                        {
                            throw new ArgumentException(label + " token must not be empty");
                        }

                        step.Bytes = StrictUtf8.GetBytes(step.Text);
                        break;
                    case "WAIT_PATH":
                        RequireFieldCount(fields, 3, label);
                        step.Kind = StepKind.WaitPath;
                        step.WatchdogMs = ParseWatchdog(fields[1], options, label);
                        step.Path = ResolvePath(DecodeUtf8(fields[2], label + " path"), options.WorkingDirectory);
                        PathSafety.ValidateWaitPath(step.Path, options.WorkingDirectory, label);
                        break;
                    case "WRITE_UTF8":
                        RequireFieldCount(fields, 2, label);
                        step.Kind = StepKind.WriteUtf8;
                        step.Text = DecodeUtf8(fields[1], label + " UTF-8 payload");
                        step.Bytes = StrictUtf8.GetBytes(step.Text);
                        ValidatePayload(step.Bytes, label);
                        break;
                    case "WRITE_BASE64":
                        RequireFieldCount(fields, 2, label);
                        step.Kind = StepKind.WriteBase64;
                        step.Bytes = DecodeBase64(fields[1], label + " binary payload");
                        ValidatePayload(step.Bytes, label);
                        break;
                    case "RESIZE":
                        RequireFieldCount(fields, 3, label);
                        step.Kind = StepKind.Resize;
                        step.Columns = ParseDimension(fields[1], label + " columns");
                        step.Rows = ParseDimension(fields[2], label + " rows");
                        break;
                    case "CREATE_RELEASE_FILE":
                        RequireFieldCount(fields, 3, label);
                        step.Kind = StepKind.CreateReleaseFile;
                        step.Path = ResolvePath(DecodeUtf8(fields[1], label + " path"), options.WorkingDirectory);
                        PathSafety.ValidateReleasePath(step.Path, options.WorkingDirectory, label);
                        step.Bytes = DecodeBase64(fields[2], label + " content");
                        if (step.Bytes.Length > MaximumPayloadBytes)
                        {
                            throw new ArgumentException(label + " content exceeds one MiB");
                        }

                        break;
                    case "ASSERT_ALIVE":
                        RequireFieldCount(fields, 1, label);
                        step.Kind = StepKind.AssertAlive;
                        break;
                    case "WAIT_EXIT":
                        RequireFieldCount(fields, 3, label);
                        step.Kind = StepKind.WaitExit;
                        step.WatchdogMs = ParseWatchdog(fields[1], options, label);
                        step.ExpectedExitCode = ParseUInt(fields[2], label + " expected exit code");
                        waitExitCount++;
                        break;
                    default:
                        throw new ArgumentException(label + " has unknown action: " + fields[0]);
                }

                steps.Add(step);
            }

            if (steps.Count == 0)
            {
                throw new ArgumentException("scenario must contain at least one action");
            }

            if (waitExitCount != 1 || steps[steps.Count - 1].Kind != StepKind.WaitExit)
            {
                throw new ArgumentException("scenario must end with exactly one WAIT_EXIT action");
            }

            return steps;
        }

        private static void ValidatePayload(byte[] bytes, string label)
        {
            if (bytes.Length == 0)
            {
                throw new ArgumentException(label + " payload must not be empty");
            }

            if (bytes.Length > MaximumPayloadBytes)
            {
                throw new ArgumentException(label + " payload exceeds one MiB");
            }
        }

        private static int ParseWatchdog(string value, Options options, string label)
        {
            int parsed = ParsePositiveInt(value, label + " watchdog");
            if (parsed > options.MaximumWatchdogMs)
            {
                throw new ArgumentException(label + " watchdog exceeds --maximum-watchdog-ms");
            }

            return parsed;
        }
    }

    private sealed class ScenarioRunner
    {
        private readonly Options options;
        private readonly Evidence evidence;
        private IntPtr inputWrite;
        private IntPtr outputRead;
        private IntPtr pseudoConsole;
        private IntPtr process;
        private IntPtr job;
        private bool processAssignedToJob;
        private CaptureReader capture;
        private PendingWrite activeWrite;
        private PseudoConsoleCloser pseudoConsoleCloser;
        private long outputCursor;
        private long nextWaitSearchFloor;

        internal ScenarioRunner(Options options, Evidence evidence)
        {
            this.options = options;
            this.evidence = evidence;
        }

        internal void Run()
        {
            Exception scenarioFailure = null;
            try
            {
                StartChild();
                for (int index = 0; index < options.Steps.Count; index++)
                {
                    Execute(index, options.Steps[index]);
                }

                CloseInput();
                ClosePseudoConsoleBounded(options.MaximumWatchdogMs);
                if (!capture.WaitForCompletion(options.MaximumWatchdogMs))
                {
                    throw new TimeoutException("capture reader did not finish before watchdog expiry");
                }

                capture.ThrowIfFailed();
                evidence.CaptureBytes = capture.Length;
                evidence.CaptureSha256 = capture.Sha256Hex();
            }
            catch (Exception error)
            {
                scenarioFailure = error;
            }

            Exception cleanupFailure = Cleanup();
            if (scenarioFailure != null && cleanupFailure != null)
            {
                throw new InvalidOperationException(
                    "scenario failed: " + scenarioFailure.Message + "; cleanup failed: " + cleanupFailure.Message,
                    scenarioFailure);
            }

            if (scenarioFailure != null)
            {
                throw scenarioFailure;
            }

            if (cleanupFailure != null)
            {
                throw cleanupFailure;
            }
        }

        private void StartChild()
        {
            SecurityAttributes attributes = new SecurityAttributes();
            attributes.Length = Marshal.SizeOf(typeof(SecurityAttributes));
            IntPtr inputRead = IntPtr.Zero;
            IntPtr outputWrite = IntPtr.Zero;
            IntPtr attributeList = IntPtr.Zero;
            IntPtr environment = IntPtr.Zero;
            ProcessInformation processInformation = new ProcessInformation();
            try
            {
                CheckBool(Native.CreatePipe(out inputRead, out inputWrite, ref attributes, 0), "CreatePipe(input)");
                CheckBool(Native.CreatePipe(out outputRead, out outputWrite, ref attributes, 0), "CreatePipe(output)");

                Coord size = new Coord((short)options.InitialColumns, (short)options.InitialRows);
                CheckHResult(Native.CreatePseudoConsole(size, inputRead, outputWrite, 0, out pseudoConsole), "CreatePseudoConsole");

                UIntPtr attributeBytes = UIntPtr.Zero;
                Native.InitializeProcThreadAttributeList(IntPtr.Zero, 1, 0, ref attributeBytes);
                int initializationError = Marshal.GetLastWin32Error();
                if (attributeBytes == UIntPtr.Zero || initializationError != Native.ErrorInsufficientBuffer)
                {
                    throw new Win32Exception(initializationError, "InitializeProcThreadAttributeList(size) failed");
                }

                attributeList = Marshal.AllocHGlobal(checked((int)attributeBytes.ToUInt64()));
                CheckBool(Native.InitializeProcThreadAttributeList(attributeList, 1, 0, ref attributeBytes), "InitializeProcThreadAttributeList");
                CheckBool(
                    Native.UpdateProcThreadAttribute(
                        attributeList,
                        0,
                        new UIntPtr(Native.ProcThreadAttributePseudoConsole),
                        pseudoConsole,
                        new UIntPtr((uint)IntPtr.Size),
                        IntPtr.Zero,
                        IntPtr.Zero),
                    "UpdateProcThreadAttribute(PSEUDOCONSOLE)");

                StartupInfoEx startup = new StartupInfoEx();
                startup.StartupInfo.Size = (uint)Marshal.SizeOf(typeof(StartupInfoEx));
                startup.AttributeList = attributeList;
                environment = BuildEnvironmentBlock(options);
                StringBuilder commandLine = new StringBuilder(BuildCommandLine(options.Executable, options.Arguments));
                job = Native.CreateJobObject(IntPtr.Zero, null);
                if (job == IntPtr.Zero)
                {
                    throw new Win32Exception(Marshal.GetLastWin32Error(), "CreateJobObjectW failed");
                }

                JobObjectExtendedLimitInformation jobLimits = new JobObjectExtendedLimitInformation();
                jobLimits.BasicLimitInformation.LimitFlags = Native.JobObjectLimitKillOnJobClose;
                CheckBool(
                    Native.SetInformationJobObject(
                        job,
                        Native.JobObjectExtendedLimitInformationClass,
                        ref jobLimits,
                        (uint)Marshal.SizeOf(typeof(JobObjectExtendedLimitInformation))),
                    "SetInformationJobObject(KILL_ON_JOB_CLOSE)");
                using (DetachedConsoleScope ignored = DetachedConsoleScope.Enter(
                    options.TestLaunchFailureStage == "detach-dispose"))
                {
                    CheckBool(
                        Native.CreateProcess(
                            options.Executable,
                            commandLine,
                            IntPtr.Zero,
                            IntPtr.Zero,
                            false,
                            Native.ExtendedStartupInfoPresent | Native.CreateUnicodeEnvironment | Native.CreateSuspended,
                            environment,
                            options.WorkingDirectory,
                            ref startup,
                            out processInformation),
                        "CreateProcessW");
                    process = processInformation.Process;
                    processInformation.Process = IntPtr.Zero;
                    evidence.ProcessId = processInformation.ProcessId;
                    InjectLaunchFailure("post-create");
                }

                InjectLaunchFailure("pre-assign");
                InjectLaunchFailure("assign");
                CheckBool(Native.AssignProcessToJobObject(job, process), "AssignProcessToJobObject");
                processAssignedToJob = true;
                InjectLaunchFailure("resume");
                uint resumeResult = Native.ResumeThread(processInformation.Thread);
                if (resumeResult == uint.MaxValue)
                {
                    throw new Win32Exception(Marshal.GetLastWin32Error(), "ResumeThread(child) failed");
                }

                CloseNative(ref processInformation.Thread);
                CloseNative(ref inputRead);
                CloseNative(ref outputWrite);

                IntPtr captureHandle = outputRead;
                outputRead = IntPtr.Zero;
                capture = new CaptureReader(captureHandle, options.CapturePath, options.TestCaptureFailAfterBytes);
                capture.Start();
            }
            finally
            {
                CloseNative(ref inputRead);
                CloseNative(ref outputWrite);
                CloseNative(ref processInformation.Thread);
                CloseNative(ref processInformation.Process);
                if (attributeList != IntPtr.Zero)
                {
                    Native.DeleteProcThreadAttributeList(attributeList);
                    Marshal.FreeHGlobal(attributeList);
                }

                if (environment != IntPtr.Zero)
                {
                    Marshal.FreeHGlobal(environment);
                }

            }
        }

        private void InjectLaunchFailure(string stage)
        {
            if (options.TestLaunchFailureStage == stage)
            {
                throw new IOException("injected launch failure at " + stage);
            }
        }

        private void Execute(int index, ScenarioStep step)
        {
            EventRecord record = new EventRecord(index, StepName(step.Kind));
            evidence.Events.Add(record);
            record.CaptureEntry = capture.Length;
            if (IsOutputTrigger(step.Kind))
            {
                // Output produced while the trigger executes is eligible for the following wait,
                // but bytes captured before the trigger began are not.
                record.TriggerCaptureOffset = record.CaptureEntry;
                nextWaitSearchFloor = Math.Max(nextWaitSearchFloor, record.TriggerCaptureOffset.Value);
            }

            try
            {
                switch (step.Kind)
                {
                    case StepKind.WaitOutputUtf8:
                        record.SearchStart = Math.Max(outputCursor, nextWaitSearchFloor);
                        record.CaptureBefore = capture.Length;
                        CaptureWaitResult waitOutput;
                        try
                        {
                            waitOutput = capture.WaitForBytes(step.Bytes, record.SearchStart.Value, step.WatchdogMs, process);
                        }
                        catch (IOException)
                        {
                            record.WaitOutcome = "capture_failure";
                            throw;
                        }
                        finally
                        {
                            record.CaptureAfter = capture.Length;
                        }

                        record.WaitOutcome = waitOutput.Outcome;
                        if (waitOutput.Outcome == "timeout")
                        {
                            throw new TimeoutException("WAIT_OUTPUT_UTF8 watchdog expired");
                        }

                        if (waitOutput.Outcome == "eof")
                        {
                            throw new EndOfStreamException("WAIT_OUTPUT_UTF8 reached EOF before token");
                        }

                        if (waitOutput.Outcome == "child_exit")
                        {
                            uint observedExitCode;
                            CheckBool(
                                Native.GetExitCodeProcess(process, out observedExitCode),
                                "GetExitCodeProcess(WAIT_OUTPUT_UTF8 child exit)");
                            evidence.ChildExitCode = observedExitCode;
                            throw new EndOfStreamException(
                                "WAIT_OUTPUT_UTF8 child exited before token while the output pipe remained open " +
                                "(exit code " + observedExitCode.ToString(CultureInfo.InvariantCulture) + ")");
                        }

                        record.MatchStart = waitOutput.MatchStart;
                        record.MatchEnd = waitOutput.MatchEnd;
                        outputCursor = waitOutput.MatchEnd.Value;
                        nextWaitSearchFloor = outputCursor;

                        break;
                    case StepKind.WaitPath:
                        WaitForPath(step.Path, step.WatchdogMs);
                        break;
                    case StepKind.WriteUtf8:
                    case StepKind.WriteBase64:
                        Write(step.Bytes, options.MaximumWatchdogMs);
                        record.ByteCount = step.Bytes.Length;
                        break;
                    case StepKind.Resize:
                        CheckHResult(
                            Native.ResizePseudoConsole(pseudoConsole, new Coord((short)step.Columns, (short)step.Rows)),
                            "ResizePseudoConsole");
                        record.Columns = step.Columns;
                        record.Rows = step.Rows;
                        break;
                    case StepKind.CreateReleaseFile:
                        PathSafety.CreateReleaseFile(
                            step.Path,
                            options.WorkingDirectory,
                            step.Bytes,
                            options.TestReleasePinMarker,
                            options.TestReleaseHoldMs);
                        record.ByteCount = step.Bytes.Length;
                        break;
                    case StepKind.AssertAlive:
                        uint aliveWait = Native.WaitForSingleObject(process, 0);
                        if (aliveWait == Native.WaitFailed)
                        {
                            throw new Win32Exception(Marshal.GetLastWin32Error(), "WaitForSingleObject(ASSERT_ALIVE) failed");
                        }

                        if (aliveWait != Native.WaitTimeout)
                        {
                            throw new InvalidOperationException("child is not alive");
                        }

                        break;
                    case StepKind.WaitExit:
                        uint wait = Native.WaitForSingleObject(process, (uint)step.WatchdogMs);
                        if (wait == Native.WaitTimeout)
                        {
                            throw new TimeoutException("WAIT_EXIT watchdog expired");
                        }

                        if (wait != Native.WaitObject0)
                        {
                            throw new Win32Exception(Marshal.GetLastWin32Error(), "WaitForSingleObject(process) failed");
                        }

                        uint childExitCode;
                        CheckBool(Native.GetExitCodeProcess(process, out childExitCode), "GetExitCodeProcess");
                        evidence.ChildExitCode = childExitCode;
                        if (childExitCode != step.ExpectedExitCode)
                        {
                            throw new InvalidOperationException(
                                "child exit code mismatch: expected " + step.ExpectedExitCode.ToString(CultureInfo.InvariantCulture) +
                                ", got " + childExitCode.ToString(CultureInfo.InvariantCulture));
                        }

                        break;
                    default:
                        throw new InvalidOperationException("unsupported scenario action");
                }

                record.Status = "success";
            }
            catch
            {
                record.Status = "failed";
                throw;
            }
            finally
            {
                record.CaptureExit = capture.Length;
                record.FinishedAtUtc = Timestamp();
            }
        }

        private static bool IsOutputTrigger(StepKind kind)
        {
            return kind == StepKind.WriteUtf8 ||
                kind == StepKind.WriteBase64 ||
                kind == StepKind.Resize ||
                kind == StepKind.CreateReleaseFile;
        }

        private void Write(byte[] bytes, int watchdogMs)
        {
            if (inputWrite == IntPtr.Zero)
            {
                throw new InvalidOperationException("ConPTY input is closed");
            }

            if (activeWrite != null)
            {
                throw new InvalidOperationException("a ConPTY input write is already active");
            }

            activeWrite = new PendingWrite(inputWrite, bytes, options.TestInputWriteDelayMs);
            activeWrite.Start();
            if (!activeWrite.WaitForCompletion(watchdogMs))
            {
                activeWrite.Cancel();
                if (activeWrite.WaitForCompletion(2000))
                {
                    activeWrite.Dispose();
                    activeWrite = null;
                }

                throw new TimeoutException("ConPTY input write watchdog expired");
            }

            try
            {
                activeWrite.ThrowIfFailed();
            }
            finally
            {
                activeWrite.Dispose();
                activeWrite = null;
            }
        }

        private void WaitForPath(string path, int watchdogMs)
        {
            Stopwatch watchdog = Stopwatch.StartNew();
            while (!PathSafety.TryValidateExistingFile(path, options.WorkingDirectory, "WAIT_PATH"))
            {
                if (watchdog.ElapsedMilliseconds >= watchdogMs)
                {
                    throw new TimeoutException("WAIT_PATH watchdog expired: " + path);
                }

                uint processWait = Native.WaitForSingleObject(process, 0);
                if (processWait == Native.WaitFailed)
                {
                    throw new Win32Exception(Marshal.GetLastWin32Error(), "WaitForSingleObject(WAIT_PATH) failed");
                }

                if (processWait != Native.WaitTimeout)
                {
                    throw new InvalidOperationException("child exited before WAIT_PATH completed: " + path);
                }

                Thread.Sleep(10);
            }
        }

        private Exception Cleanup()
        {
            List<Exception> failures = new List<Exception>();
            try
            {
                TerminateProcessTreeIfRunning();
            }
            catch (Exception error)
            {
                failures.Add(error);
            }

            try
            {
                CloseNative(ref job);
            }
            catch (Exception error)
            {
                failures.Add(error);
            }

            try
            {
                CloseInput();
            }
            catch (Exception error)
            {
                failures.Add(error);
            }

            try
            {
                CloseNative(ref inputWrite);
                CloseNative(ref outputRead);
            }
            catch (Exception error)
            {
                failures.Add(error);
            }

            bool pseudoConsoleClosed = false;
            try
            {
                BeginClosePseudoConsole();
                if (pseudoConsoleCloser == null)
                {
                    pseudoConsoleClosed = true;
                }
                else if (pseudoConsoleCloser.WaitForCompletion(Math.Min(options.MaximumWatchdogMs, 2000)))
                {
                    pseudoConsoleCloser.Dispose();
                    pseudoConsoleCloser = null;
                    pseudoConsoleClosed = true;
                }
                else
                {
                    failures.Add(new TimeoutException("ClosePseudoConsole watchdog expired during cleanup"));
                }
            }
            catch (Exception error)
            {
                failures.Add(error);
            }

            if (capture != null)
            {
                try
                {
                    if (!pseudoConsoleClosed)
                    {
                        capture.RequestStop();
                    }

                    bool captureStopped = capture.WaitForCompletion(2000);
                    if (!captureStopped)
                    {
                        capture.RequestStop();
                        captureStopped = capture.WaitForCompletion(2000);
                    }

                    if (!captureStopped)
                    {
                        failures.Add(new TimeoutException("ConPTY capture reader did not stop during cleanup"));
                    }
                    else
                    {
                        evidence.CaptureBytes = capture.Length;
                        evidence.CaptureSha256 = capture.Sha256Hex();
                        capture.Dispose();
                        capture = null;
                    }
                }
                catch (Exception error)
                {
                    failures.Add(error);
                }
            }

            try
            {
                CloseNative(ref process);
            }
            catch (Exception error)
            {
                failures.Add(error);
            }

            if (failures.Count == 0)
            {
                return null;
            }

            return new AggregateException("one or more ConPTY cleanup operations failed", failures);
        }

        private void TerminateProcessTreeIfRunning()
        {
            if (process == IntPtr.Zero)
            {
                return;
            }

            uint initialWait = Native.WaitForSingleObject(process, 0);
            if (initialWait == Native.WaitFailed)
            {
                throw new Win32Exception(Marshal.GetLastWin32Error(), "WaitForSingleObject(process cleanup probe) failed");
            }

            if (initialWait != Native.WaitTimeout)
            {
                return;
            }

            bool terminated = processAssignedToJob && job != IntPtr.Zero
                ? Native.TerminateJobObject(job, ObserverFailureExitCode)
                : Native.TerminateProcess(process, ObserverFailureExitCode);
            if (!terminated)
            {
                int terminationError = Marshal.GetLastWin32Error();
                uint racedWait = Native.WaitForSingleObject(process, 0);
                if (racedWait == Native.WaitFailed)
                {
                    throw new Win32Exception(Marshal.GetLastWin32Error(), "WaitForSingleObject(process cleanup race) failed");
                }

                if (racedWait == Native.WaitTimeout)
                {
                    throw new Win32Exception(
                        terminationError,
                        processAssignedToJob && job != IntPtr.Zero
                            ? "TerminateJobObject(cleanup) failed"
                            : "TerminateProcess(cleanup) failed");
                }
            }

            uint terminatedWait = Native.WaitForSingleObject(process, 2000);
            if (terminatedWait == Native.WaitFailed)
            {
                throw new Win32Exception(Marshal.GetLastWin32Error(), "WaitForSingleObject(process cleanup termination) failed");
            }

            if (terminatedWait == Native.WaitTimeout)
            {
                throw new TimeoutException("child did not exit after cleanup termination");
            }
        }

        private void CloseInput()
        {
            if (activeWrite != null)
            {
                activeWrite.Cancel();
                if (!activeWrite.WaitForCompletion(2000))
                {
                    throw new TimeoutException("ConPTY input writer did not stop during cleanup");
                }

                activeWrite.Dispose();
                activeWrite = null;
            }

            CloseNative(ref inputWrite);
        }

        private void BeginClosePseudoConsole()
        {
            if (pseudoConsole != IntPtr.Zero)
            {
                pseudoConsoleCloser = new PseudoConsoleCloser(pseudoConsole, options.TestCloseDelayMs);
                pseudoConsole = IntPtr.Zero;
                pseudoConsoleCloser.Start();
            }
        }

        private void ClosePseudoConsoleBounded(int watchdogMs)
        {
            BeginClosePseudoConsole();
            if (pseudoConsoleCloser != null)
            {
                if (!pseudoConsoleCloser.WaitForCompletion(watchdogMs))
                {
                    throw new TimeoutException("ClosePseudoConsole watchdog expired");
                }

                pseudoConsoleCloser.Dispose();
                pseudoConsoleCloser = null;
            }
        }
    }

    private sealed class PseudoConsoleCloser : IDisposable
    {
        private readonly IntPtr pseudoConsole;
        private readonly int testDelayMs;
        private readonly ManualResetEvent completed = new ManualResetEvent(false);
        private readonly Thread thread;

        internal PseudoConsoleCloser(IntPtr pseudoConsole, int testDelayMs)
        {
            this.pseudoConsole = pseudoConsole;
            this.testDelayMs = testDelayMs;
            thread = new Thread(Close);
            thread.IsBackground = true;
            thread.Name = "colay-conpty-close";
        }

        internal void Start()
        {
            thread.Start();
        }

        internal bool WaitForCompletion(int watchdogMs)
        {
            return completed.WaitOne(watchdogMs);
        }

        public void Dispose()
        {
            if (!completed.WaitOne(0))
            {
                throw new InvalidOperationException("cannot dispose an active ClosePseudoConsole worker");
            }

            completed.Dispose();
        }

        private void Close()
        {
            try
            {
                if (testDelayMs != 0)
                {
                    Thread.Sleep(testDelayMs);
                }

                Native.ClosePseudoConsole(pseudoConsole);
            }
            finally
            {
                completed.Set();
            }
        }
    }

    private sealed class DetachedConsoleScope : IDisposable
    {
        private readonly IntPtr input;
        private readonly IntPtr output;
        private readonly IntPtr error;
        private readonly bool detached;
        private readonly bool testFailOnDispose;
        private bool disposed;

        private DetachedConsoleScope(IntPtr input, IntPtr output, IntPtr error, bool detached, bool testFailOnDispose)
        {
            this.input = input;
            this.output = output;
            this.error = error;
            this.detached = detached;
            this.testFailOnDispose = testFailOnDispose;
        }

        internal static DetachedConsoleScope Enter(bool testFailOnDispose)
        {
            IntPtr input = Native.GetStdHandle(Native.StdInputHandle);
            IntPtr output = Native.GetStdHandle(Native.StdOutputHandle);
            IntPtr error = Native.GetStdHandle(Native.StdErrorHandle);
            bool detached = Native.FreeConsole();
            if (!detached)
            {
                int errorCode = Marshal.GetLastWin32Error();
                if (errorCode != Native.ErrorInvalidHandle)
                {
                    throw new Win32Exception(errorCode, "FreeConsole failed");
                }
            }

            try
            {
                // With STARTF_USESTDHANDLES intentionally absent, null inherited entries let Windows
                // populate the hosted process standard handles from the pseudoconsole.
                CheckBool(Native.SetStdHandle(Native.StdInputHandle, IntPtr.Zero), "SetStdHandle(stdin=null)");
                CheckBool(Native.SetStdHandle(Native.StdOutputHandle, IntPtr.Zero), "SetStdHandle(stdout=null)");
                CheckBool(Native.SetStdHandle(Native.StdErrorHandle, IntPtr.Zero), "SetStdHandle(stderr=null)");
                return new DetachedConsoleScope(input, output, error, detached, testFailOnDispose);
            }
            catch
            {
                if (detached)
                {
                    Native.AttachConsole(Native.AttachParentProcess);
                }

                Native.SetStdHandle(Native.StdInputHandle, input);
                Native.SetStdHandle(Native.StdOutputHandle, output);
                Native.SetStdHandle(Native.StdErrorHandle, error);
                throw;
            }
        }

        public void Dispose()
        {
            if (disposed)
            {
                return;
            }

            disposed = true;
            if (detached)
            {
                CheckBool(Native.AttachConsole(Native.AttachParentProcess), "AttachConsole(parent)");
            }

            bool restoredInput = Native.SetStdHandle(Native.StdInputHandle, input);
            bool restoredOutput = Native.SetStdHandle(Native.StdOutputHandle, output);
            bool restoredError = Native.SetStdHandle(Native.StdErrorHandle, error);
            if (!restoredInput || !restoredOutput || !restoredError)
            {
                throw new Win32Exception(Marshal.GetLastWin32Error(), "restoring standard handles failed");
            }

            if (testFailOnDispose)
            {
                throw new IOException("injected launch failure at detach-dispose");
            }
        }
    }

    private sealed class PendingWrite : IDisposable
    {
        private readonly object gate = new object();
        private readonly IntPtr pipe;
        private readonly byte[] bytes;
        private readonly int testDelayMs;
        private readonly ManualResetEvent ready = new ManualResetEvent(false);
        private readonly ManualResetEvent completed = new ManualResetEvent(false);
        private readonly ManualResetEvent cancellation = new ManualResetEvent(false);
        private readonly Thread thread;
        private IntPtr threadHandle;
        private Exception failure;

        internal PendingWrite(IntPtr pipe, byte[] bytes, int testDelayMs)
        {
            this.pipe = pipe;
            this.bytes = bytes;
            this.testDelayMs = testDelayMs;
            thread = new Thread(Pump);
            thread.IsBackground = true;
            thread.Name = "colay-conpty-input";
        }

        internal void Start()
        {
            thread.Start();
            if (!ready.WaitOne(2000))
            {
                throw new TimeoutException("ConPTY input writer did not initialize");
            }
        }

        internal bool WaitForCompletion(int watchdogMs)
        {
            return completed.WaitOne(watchdogMs);
        }

        internal void Cancel()
        {
            cancellation.Set();
            IntPtr handle;
            lock (gate)
            {
                handle = threadHandle;
            }

            if (handle != IntPtr.Zero && !Native.CancelSynchronousIo(handle))
            {
                int error = Marshal.GetLastWin32Error();
                if (error != Native.ErrorNotFound && !completed.WaitOne(0))
                {
                    lock (gate)
                    {
                        if (failure == null)
                        {
                            failure = new Win32Exception(error, "CancelSynchronousIo(input writer) failed");
                        }
                    }
                }
            }
        }

        internal void ThrowIfFailed()
        {
            lock (gate)
            {
                if (failure != null)
                {
                    throw new IOException("ConPTY input write failed", failure);
                }
            }
        }

        public void Dispose()
        {
            if (!completed.WaitOne(0))
            {
                throw new InvalidOperationException("cannot dispose an active ConPTY input writer");
            }

            CloseNative(ref threadHandle);
            ready.Dispose();
            completed.Dispose();
            cancellation.Dispose();
        }

        private void Pump()
        {
            try
            {
                IntPtr duplicated;
                CheckBool(
                    Native.DuplicateHandle(
                        Native.GetCurrentProcess(),
                        Native.GetCurrentThread(),
                        Native.GetCurrentProcess(),
                        out duplicated,
                        0,
                        false,
                        Native.DuplicateSameAccess),
                    "DuplicateHandle(input writer thread)");
                lock (gate)
                {
                    threadHandle = duplicated;
                }

                ready.Set();
                if (testDelayMs != 0 && cancellation.WaitOne(testDelayMs))
                {
                    throw new OperationCanceledException("ConPTY input write was cancelled during the test delay");
                }

                int offset = 0;
                while (offset < bytes.Length)
                {
                    if (cancellation.WaitOne(0))
                    {
                        throw new OperationCanceledException("ConPTY input write was cancelled");
                    }

                    byte[] chunk;
                    if (offset == 0)
                    {
                        chunk = bytes;
                    }
                    else
                    {
                        chunk = new byte[bytes.Length - offset];
                        Buffer.BlockCopy(bytes, offset, chunk, 0, chunk.Length);
                    }

                    uint written;
                    if (!Native.WriteFile(pipe, chunk, (uint)chunk.Length, out written, IntPtr.Zero))
                    {
                        int error = Marshal.GetLastWin32Error();
                        if (error == Native.ErrorOperationAborted && cancellation.WaitOne(0))
                        {
                            throw new OperationCanceledException("ConPTY input write was cancelled");
                        }

                        throw new Win32Exception(error, "WriteFile(ConPTY input) failed");
                    }

                    if (written == 0)
                    {
                        throw new IOException("WriteFile(ConPTY input) completed without progress");
                    }

                    offset = checked(offset + (int)written);
                }
            }
            catch (Exception error)
            {
                lock (gate)
                {
                    if (failure == null)
                    {
                        failure = error;
                    }
                }
            }
            finally
            {
                ready.Set();
                completed.Set();
            }
        }
    }

    private sealed class CaptureReader : IDisposable
    {
        private readonly object gate = new object();
        private readonly SafeFileHandle output;
        private readonly FileStream capture;
        private readonly MemoryStream bytes = new MemoryStream();
        private readonly Thread thread;
        private readonly int testFailAfterBytes;
        private Exception failure;
        private bool completed;
        private bool started;
        private bool stopRequested;

        internal CaptureReader(IntPtr outputRead, string capturePath, int testFailAfterBytes)
        {
            SafeFileHandle outputHandle = new SafeFileHandle(outputRead, true);
            FileStream openedCapture = null;
            try
            {
                openedCapture = new FileStream(capturePath, FileMode.CreateNew, FileAccess.Write, FileShare.Read);
                Thread openedThread = new Thread(Pump);
                openedThread.IsBackground = true;
                openedThread.Name = "colay-conpty-capture";
                output = outputHandle;
                capture = openedCapture;
                thread = openedThread;
                this.testFailAfterBytes = testFailAfterBytes;
                outputHandle = null;
                openedCapture = null;
            }
            finally
            {
                if (outputHandle != null)
                {
                    outputHandle.Dispose();
                }

                if (openedCapture != null)
                {
                    openedCapture.Dispose();
                }
            }
        }

        internal long Length
        {
            get
            {
                lock (gate)
                {
                    return bytes.Length;
                }
            }
        }

        internal void Start()
        {
            thread.Start();
            started = true;
        }

        internal CaptureWaitResult WaitForBytes(byte[] token, long searchStart, int watchdogMs, IntPtr process)
        {
            Stopwatch watchdog = Stopwatch.StartNew();
            bool childExited = false;
            lock (gate)
            {
                while (true)
                {
                    if (failure != null)
                    {
                        throw new IOException("ConPTY capture failed: " + failure.Message, failure);
                    }

                    int matchStart = IndexOf(
                        bytes.GetBuffer(),
                        checked((int)bytes.Length),
                        token,
                        checked((int)searchStart));
                    if (matchStart >= 0)
                    {
                        return CaptureWaitResult.Match(matchStart, checked(matchStart + token.Length), bytes.Length);
                    }

                    if (completed)
                    {
                        return CaptureWaitResult.EndOfFile(bytes.Length);
                    }

                    uint processWait = Native.WaitForSingleObject(process, 0);
                    if (processWait == Native.WaitFailed)
                    {
                        throw new Win32Exception(Marshal.GetLastWin32Error(), "WaitForSingleObject(process) failed while waiting for output");
                    }

                    if (processWait == Native.WaitObject0)
                    {
                        childExited = true;
                    }

                    long remaining = watchdogMs - watchdog.ElapsedMilliseconds;
                    if (remaining <= 0)
                    {
                        return childExited
                            ? CaptureWaitResult.ChildExit(bytes.Length)
                            : CaptureWaitResult.Timeout(bytes.Length);
                    }

                    Monitor.Wait(gate, (int)Math.Min(remaining, 10));
                }

            }
        }

        internal bool WaitForCompletion(int watchdogMs)
        {
            if (!started)
            {
                return true;
            }

            return thread.Join(watchdogMs);
        }

        internal void RequestStop()
        {
            lock (gate)
            {
                stopRequested = true;
                Monitor.PulseAll(gate);
            }
        }

        internal void ThrowIfFailed()
        {
            lock (gate)
            {
                if (failure != null)
                {
                    throw new IOException("ConPTY capture failed: " + failure.Message, failure);
                }
            }
        }

        internal string Sha256Hex()
        {
            byte[] snapshot;
            lock (gate)
            {
                snapshot = bytes.ToArray();
            }

            using (SHA256 hash = SHA256.Create())
            {
                return Hex(hash.ComputeHash(snapshot));
            }
        }

        public void Dispose()
        {
            if (started && !thread.Join(0))
            {
                throw new InvalidOperationException("cannot dispose an active ConPTY capture reader");
            }

            output.Dispose();
            capture.Dispose();
            bytes.Dispose();
        }

        private void Pump()
        {
            try
            {
                byte[] buffer = new byte[8192];
                while (true)
                {
                    lock (gate)
                    {
                        if (stopRequested)
                        {
                            break;
                        }
                    }

                    uint available;
                    if (!Native.PeekNamedPipe(output.DangerousGetHandle(), IntPtr.Zero, 0, IntPtr.Zero, out available, IntPtr.Zero))
                    {
                        int error = Marshal.GetLastWin32Error();
                        if (error == Native.ErrorBrokenPipe || error == Native.ErrorNoData)
                        {
                            break;
                        }

                        throw new Win32Exception(error, "PeekNamedPipe(ConPTY output) failed");
                    }

                    if (available == 0)
                    {
                        Thread.Sleep(5);
                        continue;
                    }

                    uint requested = Math.Min((uint)buffer.Length, available);
                    uint read;
                    if (!Native.ReadFile(output.DangerousGetHandle(), buffer, requested, out read, IntPtr.Zero))
                    {
                        int error = Marshal.GetLastWin32Error();
                        if (error == Native.ErrorBrokenPipe || error == Native.ErrorNoData)
                        {
                            break;
                        }

                        throw new Win32Exception(error, "ReadFile(ConPTY output) failed");
                    }

                    if (read == 0)
                    {
                        Thread.Sleep(1);
                        continue;
                    }

                    int count = checked((int)read);
                    lock (gate)
                    {
                        if (failure == null)
                        {
                            try
                            {
                                int accepted = count;
                                if (testFailAfterBytes >= 0 && bytes.Length + count > testFailAfterBytes)
                                {
                                    accepted = checked(testFailAfterBytes - (int)bytes.Length);
                                }

                                if (accepted > 0)
                                {
                                    capture.Write(buffer, 0, accepted);
                                    capture.Flush();
                                    bytes.Write(buffer, 0, accepted);
                                }

                                if (accepted != count)
                                {
                                    throw new IOException(
                                        "injected capture failure after " +
                                        testFailAfterBytes.ToString(CultureInfo.InvariantCulture) +
                                        " bytes");
                                }
                            }
                            catch (Exception error)
                            {
                                failure = error;
                            }
                        }

                        Monitor.PulseAll(gate);
                    }
                }
            }
            catch (Exception error)
            {
                lock (gate)
                {
                    if (failure == null)
                    {
                        failure = error;
                    }
                }
            }
            finally
            {
                lock (gate)
                {
                    completed = true;
                    Monitor.PulseAll(gate);
                }
            }
        }

        private static int IndexOf(byte[] haystack, int haystackLength, byte[] needle, int searchStart)
        {
            if (needle.Length > haystackLength || searchStart > haystackLength - needle.Length)
            {
                return -1;
            }

            for (int start = searchStart; start <= haystackLength - needle.Length; start++)
            {
                int offset = 0;
                while (offset < needle.Length && haystack[start + offset] == needle[offset])
                {
                    offset++;
                }

                if (offset == needle.Length)
                {
                    return start;
                }
            }

            return -1;
        }
    }

    private sealed class CaptureWaitResult
    {
        internal readonly string Outcome;
        internal readonly long ObservedLength;
        internal readonly long? MatchStart;
        internal readonly long? MatchEnd;

        private CaptureWaitResult(string outcome, long observedLength, long? matchStart, long? matchEnd)
        {
            Outcome = outcome;
            ObservedLength = observedLength;
            MatchStart = matchStart;
            MatchEnd = matchEnd;
        }

        internal static CaptureWaitResult Match(long start, long end, long observedLength)
        {
            return new CaptureWaitResult("match", observedLength, start, end);
        }

        internal static CaptureWaitResult EndOfFile(long observedLength)
        {
            return new CaptureWaitResult("eof", observedLength, null, null);
        }

        internal static CaptureWaitResult Timeout(long observedLength)
        {
            return new CaptureWaitResult("timeout", observedLength, null, null);
        }

        internal static CaptureWaitResult ChildExit(long observedLength)
        {
            return new CaptureWaitResult("child_exit", observedLength, null, null);
        }
    }

    private sealed class Evidence
    {
        internal const int SchemaVersion = 1;
        internal string Status = "failed";
        internal readonly string StartedAtUtc = Timestamp();
        internal string FinishedAtUtc;
        internal readonly string Executable;
        internal readonly int ArgumentCount;
        internal readonly string WorkingDirectory;
        internal readonly string ScenarioPath;
        internal readonly string CapturePath;
        internal readonly int InitialColumns;
        internal readonly int InitialRows;
        internal readonly int MaximumWatchdogMs;
        internal readonly string EnvironmentMode;
        internal readonly List<string> EnvironmentOverrideNames;
        internal uint? ProcessId;
        internal uint? ChildExitCode;
        internal long? CaptureBytes;
        internal string CaptureSha256;
        internal string ObserverError;
        internal readonly List<EventRecord> Events = new List<EventRecord>();

        internal Evidence(Options options)
        {
            Executable = options.Executable;
            ArgumentCount = options.Arguments.Count;
            WorkingDirectory = options.WorkingDirectory;
            ScenarioPath = options.ScenarioPath;
            CapturePath = options.CapturePath;
            InitialColumns = options.InitialColumns;
            InitialRows = options.InitialRows;
            MaximumWatchdogMs = options.MaximumWatchdogMs;
            EnvironmentMode = options.EnvironmentMode;
            EnvironmentOverrideNames = new List<string>(options.EnvironmentOverrides.Keys);
        }
    }

    private sealed class EventRecord
    {
        internal readonly int Index;
        internal readonly string Kind;
        internal readonly string StartedAtUtc = Timestamp();
        internal string FinishedAtUtc;
        internal string Status = "failed";
        internal int? Columns;
        internal int? Rows;
        internal int? ByteCount;
        internal long? CaptureEntry;
        internal long? CaptureExit;
        internal long? TriggerCaptureOffset;
        internal long? SearchStart;
        internal long? CaptureBefore;
        internal long? CaptureAfter;
        internal long? MatchStart;
        internal long? MatchEnd;
        internal string WaitOutcome;

        internal EventRecord(int index, string kind)
        {
            Index = index;
            Kind = kind;
        }
    }

    private static class EvidenceWriter
    {
        internal static void Write(string path, Evidence evidence)
        {
            string temporary = path + ".tmp-" + Guid.NewGuid().ToString("N");
            try
            {
                using (FileStream file = new FileStream(temporary, FileMode.CreateNew, FileAccess.Write, FileShare.None))
                using (StreamWriter output = new StreamWriter(file, new UTF8Encoding(false)))
                {
                    output.Write('{');
                    Number(output, "schema_version", Evidence.SchemaVersion, false);
                    String(output, "status", evidence.Status, true);
                    String(output, "started_at_utc", evidence.StartedAtUtc, true);
                    String(output, "finished_at_utc", evidence.FinishedAtUtc, true);
                    String(output, "executable", evidence.Executable, true);
                    Number(output, "argument_count", evidence.ArgumentCount, true);
                    String(output, "working_directory", evidence.WorkingDirectory, true);
                    String(output, "scenario_path", evidence.ScenarioPath, true);
                    String(output, "capture_path", evidence.CapturePath, true);
                    Number(output, "initial_columns", evidence.InitialColumns, true);
                    Number(output, "initial_rows", evidence.InitialRows, true);
                    Number(output, "maximum_watchdog_ms", evidence.MaximumWatchdogMs, true);
                    String(output, "environment_mode", evidence.EnvironmentMode, true);
                    output.Write(",\"environment_override_names\":[");
                    for (int index = 0; index < evidence.EnvironmentOverrideNames.Count; index++)
                    {
                        if (index != 0)
                        {
                            output.Write(',');
                        }

                        JsonString(output, evidence.EnvironmentOverrideNames[index]);
                    }

                    output.Write(']');
                    NullableNumber(output, "process_id", evidence.ProcessId, true);
                    NullableNumber(output, "child_exit_code", evidence.ChildExitCode, true);
                    NullableNumber(output, "capture_bytes", evidence.CaptureBytes, true);
                    NullableString(output, "capture_sha256", evidence.CaptureSha256, true);
                    NullableString(output, "observer_error", evidence.ObserverError, true);
                    output.Write(",\"events\":[");
                    for (int index = 0; index < evidence.Events.Count; index++)
                    {
                        if (index != 0)
                        {
                            output.Write(',');
                        }

                        EventRecord record = evidence.Events[index];
                        output.Write('{');
                        Number(output, "index", record.Index, false);
                        String(output, "kind", record.Kind, true);
                        String(output, "status", record.Status, true);
                        String(output, "started_at_utc", record.StartedAtUtc, true);
                        String(output, "finished_at_utc", record.FinishedAtUtc, true);
                        NullableNumber(output, "columns", record.Columns, true);
                        NullableNumber(output, "rows", record.Rows, true);
                        NullableNumber(output, "byte_count", record.ByteCount, true);
                        NullableNumber(output, "capture_entry", record.CaptureEntry, true);
                        NullableNumber(output, "capture_exit", record.CaptureExit, true);
                        NullableNumber(output, "trigger_capture_offset", record.TriggerCaptureOffset, true);
                        NullableNumber(output, "search_start", record.SearchStart, true);
                        NullableNumber(output, "capture_before", record.CaptureBefore, true);
                        NullableNumber(output, "capture_after", record.CaptureAfter, true);
                        NullableNumber(output, "match_start", record.MatchStart, true);
                        NullableNumber(output, "match_end", record.MatchEnd, true);
                        NullableString(output, "wait_outcome", record.WaitOutcome, true);
                        output.Write('}');
                    }

                    output.Write("]}");
                }

                if (File.Exists(path))
                {
                    throw new IOException("refusing to overwrite evidence: " + path);
                }

                File.Move(temporary, path);
            }
            finally
            {
                if (File.Exists(temporary))
                {
                    File.Delete(temporary);
                }
            }
        }

        private static void String(StreamWriter output, string name, string value, bool comma)
        {
            Prefix(output, name, comma);
            JsonString(output, value);
        }

        private static void NullableString(StreamWriter output, string name, string value, bool comma)
        {
            Prefix(output, name, comma);
            if (value == null)
            {
                output.Write("null");
            }
            else
            {
                JsonString(output, value);
            }
        }

        private static void Number(StreamWriter output, string name, long value, bool comma)
        {
            Prefix(output, name, comma);
            output.Write(value.ToString(CultureInfo.InvariantCulture));
        }

        private static void NullableNumber<T>(StreamWriter output, string name, T? value, bool comma) where T : struct, IFormattable
        {
            Prefix(output, name, comma);
            if (value.HasValue)
            {
                output.Write(value.Value.ToString(null, CultureInfo.InvariantCulture));
            }
            else
            {
                output.Write("null");
            }
        }

        private static void Prefix(StreamWriter output, string name, bool comma)
        {
            if (comma)
            {
                output.Write(',');
            }

            JsonString(output, name);
            output.Write(':');
        }

        private static void JsonString(StreamWriter output, string value)
        {
            output.Write('"');
            for (int index = 0; index < value.Length; index++)
            {
                char current = value[index];
                switch (current)
                {
                    case '"': output.Write("\\\""); break;
                    case '\\': output.Write("\\\\"); break;
                    case '\b': output.Write("\\b"); break;
                    case '\f': output.Write("\\f"); break;
                    case '\n': output.Write("\\n"); break;
                    case '\r': output.Write("\\r"); break;
                    case '\t': output.Write("\\t"); break;
                    default:
                        if (current < 0x20)
                        {
                            output.Write("\\u");
                            output.Write(((int)current).ToString("x4", CultureInfo.InvariantCulture));
                        }
                        else
                        {
                            output.Write(current);
                        }

                        break;
                }
            }

            output.Write('"');
        }
    }

    private static string[] ReadStrictLines(string path, string expectedHeader)
    {
        if (!File.Exists(path))
        {
            throw new ArgumentException("input file does not exist: " + path);
        }

        string text;
        try
        {
            text = StrictUtf8.GetString(File.ReadAllBytes(path));
        }
        catch (DecoderFallbackException error)
        {
            throw new ArgumentException("input file is not strict UTF-8: " + path, error);
        }

        if (text.IndexOf('\0') >= 0 || text.Replace("\r\n", string.Empty).IndexOf('\r') >= 0)
        {
            throw new ArgumentException("input file contains NUL or bare carriage return: " + path);
        }

        string[] lines = text.Replace("\r\n", "\n").Split(new[] { '\n' }, StringSplitOptions.None);
        int length = lines.Length;
        if (length != 0 && lines[length - 1].Length == 0)
        {
            length--;
        }

        if (length == 0 || !string.Equals(lines[0], expectedHeader, StringComparison.Ordinal))
        {
            throw new ArgumentException("input file has invalid header; expected " + expectedHeader + ": " + path);
        }

        string[] result = new string[length];
        Array.Copy(lines, result, length);
        for (int index = 0; index < result.Length; index++)
        {
            if (result[index].Length == 0)
            {
                throw new ArgumentException("input file contains an empty line: " + path);
            }
        }

        return result;
    }

    private static string[] SplitExact(string line, int count, string label)
    {
        string[] fields = line.Split(new[] { '\t' }, StringSplitOptions.None);
        RequireFieldCount(fields, count, label);
        return fields;
    }

    private static void RequireFieldCount(string[] fields, int count, string label)
    {
        if (fields.Length != count)
        {
            throw new ArgumentException(label + " must contain exactly " + count.ToString(CultureInfo.InvariantCulture) + " tab-separated fields");
        }
    }

    private static byte[] DecodeBase64(string encoded, string label)
    {
        try
        {
            return Convert.FromBase64String(encoded);
        }
        catch (FormatException error)
        {
            throw new ArgumentException(label + " is not valid base64", error);
        }
    }

    private static string DecodeUtf8(string encoded, string label)
    {
        try
        {
            return StrictUtf8.GetString(DecodeBase64(encoded, label));
        }
        catch (DecoderFallbackException error)
        {
            throw new ArgumentException(label + " is not valid UTF-8", error);
        }
    }

    private static int ParsePositiveInt(string value, string label)
    {
        int parsed;
        if (!int.TryParse(value, NumberStyles.None, CultureInfo.InvariantCulture, out parsed) || parsed <= 0)
        {
            throw new ArgumentException(label + " must be a positive 32-bit integer");
        }

        return parsed;
    }

    private static int ParseDimension(string value, string label)
    {
        int parsed = ParsePositiveInt(value, label);
        if (parsed > short.MaxValue)
        {
            throw new ArgumentException(label + " must not exceed " + short.MaxValue.ToString(CultureInfo.InvariantCulture));
        }

        return parsed;
    }

    private static uint ParseUInt(string value, string label)
    {
        uint parsed;
        if (!uint.TryParse(value, NumberStyles.None, CultureInfo.InvariantCulture, out parsed))
        {
            throw new ArgumentException(label + " must be an unsigned 32-bit integer");
        }

        return parsed;
    }

    private static string ResolvePath(string value, string workingDirectory)
    {
        if (string.IsNullOrEmpty(value) || value.IndexOf('\0') >= 0)
        {
            throw new ArgumentException("scenario path must not be empty or contain NUL");
        }

        return Path.GetFullPath(Path.IsPathRooted(value) ? value : Path.Combine(workingDirectory, value));
    }

    private static class PathSafety
    {
        internal static void ValidateWaitPath(string path, string root, string label)
        {
            using (DirectoryPin pin = PinParent(path, root, label))
            {
                pin.Verify();
                TryValidateExistingFile(path, root, label);
            }
        }

        internal static void ValidateReleasePath(string path, string root, string label)
        {
            using (DirectoryPin pin = PinParent(path, root, label))
            {
                pin.Verify();
                EnsureTargetMissing(path, label);
            }
        }

        internal static bool TryValidateExistingFile(string path, string root, string label)
        {
            using (DirectoryPin pin = PinParent(path, root, label))
            using (SafeFileHandle file = OpenExistingNode(path, true))
            {
                if (file == null)
                {
                    return false;
                }

                ByHandleFileInformation information = GetInformation(file, label + " target");
                RejectReparse(information, label + " target");
                if ((information.FileAttributes & Native.FileAttributeDirectory) != 0)
                {
                    throw new IOException(label + " target must be a file: " + path);
                }

                RequireCanonicalContained(CanonicalPath(file, label + " target"), pin.RootCanonical, label);
                pin.Verify();
                return true;
            }
        }

        internal static void CreateReleaseFile(
            string path,
            string root,
            byte[] content,
            string testPinMarker,
            int testHoldMs)
        {
            string label = "CREATE_RELEASE_FILE";
            using (DirectoryPin pin = PinParent(path, root, label))
            {
                pin.Verify();
                EnsureTargetMissing(path, label);
                HoldReleasePinForTest(pin, testPinMarker, testHoldMs, label);
                string temporary = Path.Combine(
                    pin.ParentPath,
                    ".colay-release-" + Guid.NewGuid().ToString("N") + ".tmp");
                bool moved = false;
                SafeFileHandle temporaryNode = null;
                FileStream publishedReader = null;
                try
                {
                    using (FileStream release = new FileStream(
                        temporary,
                        FileMode.CreateNew,
                        FileAccess.Write,
                        FileShare.Read | FileShare.Delete))
                    {
                        release.Write(content, 0, content.Length);
                        release.Flush(true);
                        FileIdentity temporaryIdentity = Identity(release.SafeFileHandle, label + " temporary file");
                        temporaryNode = OpenExistingNode(temporary, false);
                        ByHandleFileInformation temporaryInformation =
                            GetInformation(temporaryNode, label + " temporary node");
                        RejectReparse(temporaryInformation, label + " temporary node");
                        if ((temporaryInformation.FileAttributes & Native.FileAttributeDirectory) != 0)
                        {
                            throw new IOException(label + " temporary node became a directory");
                        }

                        if (!temporaryIdentity.Equals(Identity(temporaryNode, label + " temporary node")))
                        {
                            throw new IOException(label + " temporary identity changed before atomic move");
                        }

                        RequireCanonicalContained(
                            CanonicalPath(temporaryNode, label + " temporary node"),
                            pin.RootCanonical,
                            label);
                    }

                    publishedReader = new FileStream(
                        temporary,
                        FileMode.Open,
                        FileAccess.Read,
                        FileShare.Read | FileShare.Delete);
                    FileIdentity publishedIdentity = Identity(publishedReader.SafeFileHandle, label + " published reader");
                    if (!publishedIdentity.Equals(Identity(temporaryNode, label + " temporary node after write")))
                    {
                        throw new IOException(label + " temporary identity changed after closing the writer");
                    }

                    if (publishedReader.Length != content.Length)
                    {
                        throw new IOException(label + " published reader observed an incomplete file");
                    }

                    byte[] actualContent = new byte[content.Length];
                    int contentOffset = 0;
                    while (contentOffset < actualContent.Length)
                    {
                        int read = publishedReader.Read(
                            actualContent,
                            contentOffset,
                            actualContent.Length - contentOffset);
                        if (read == 0)
                        {
                            throw new EndOfStreamException(label + " published reader reached EOF before the expected content");
                        }

                        contentOffset = checked(contentOffset + read);
                    }

                    for (int index = 0; index < content.Length; index++)
                    {
                        if (actualContent[index] != content[index])
                        {
                            throw new IOException(label + " published reader observed modified content");
                        }
                    }

                    pin.Verify();
                    EnsureTargetMissing(path, label);
                    File.Move(temporary, path);
                    moved = true;
                    pin.Verify();

                    using (SafeFileHandle destination = OpenExistingNode(path, false))
                    {
                        ByHandleFileInformation destinationInformation = GetInformation(destination, label + " destination");
                        RejectReparse(destinationInformation, label + " destination");
                        if ((destinationInformation.FileAttributes & Native.FileAttributeDirectory) != 0)
                        {
                            throw new IOException(label + " destination became a directory");
                        }

                        if (!publishedIdentity.Equals(Identity(destination, label + " destination")))
                        {
                            throw new IOException(label + " destination identity changed during atomic move");
                        }

                        RequireCanonicalContained(CanonicalPath(destination, label + " destination"), pin.RootCanonical, label);
                        using (FileStream reader = new FileStream(
                            path,
                            FileMode.Open,
                            FileAccess.Read,
                            FileShare.Read))
                        {
                            if (!publishedIdentity.Equals(Identity(reader.SafeFileHandle, label + " ordinary reader")))
                            {
                                throw new IOException(label + " ordinary reader opened a different file identity");
                            }

                            if (reader.Length != content.Length)
                            {
                                throw new IOException(label + " ordinary reader observed an incomplete file");
                            }
                        }
                    }
                }
                finally
                {
                    if (publishedReader != null)
                    {
                        publishedReader.Dispose();
                    }

                    if (temporaryNode != null)
                    {
                        temporaryNode.Dispose();
                    }

                    if (!moved && pin.StillMatches() && File.Exists(temporary))
                    {
                        File.Delete(temporary);
                    }
                }
            }
        }

        private static void HoldReleasePinForTest(
            DirectoryPin pin,
            string markerPath,
            int holdMs,
            string label)
        {
            if (string.IsNullOrEmpty(markerPath))
            {
                return;
            }

            string markerParent = Path.GetDirectoryName(markerPath);
            if (!string.Equals(markerParent, pin.ParentPath, StringComparison.OrdinalIgnoreCase))
            {
                throw new ArgumentException("--test-release-pin-marker must share the release target parent");
            }

            EnsureTargetMissing(markerPath, label + " test marker");
            using (FileStream marker = new FileStream(
                markerPath,
                FileMode.CreateNew,
                FileAccess.Write,
                FileShare.Read | FileShare.Delete))
            {
                byte[] markerBytes = StrictUtf8.GetBytes("pinned");
                marker.Write(markerBytes, 0, markerBytes.Length);
                marker.Flush(true);
            }

            Thread.Sleep(holdMs);
            pin.Verify();
        }

        private static DirectoryPin PinParent(string path, string root, string label)
        {
            string fullRoot = Path.GetFullPath(root);
            string volumeRoot = Path.GetPathRoot(fullRoot);
            if (!string.Equals(fullRoot, volumeRoot, StringComparison.OrdinalIgnoreCase))
            {
                fullRoot = fullRoot.TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
            }
            string fullPath = Path.GetFullPath(path);
            string rootPrefix = fullRoot.EndsWith(Path.DirectorySeparatorChar.ToString(), StringComparison.Ordinal)
                ? fullRoot
                : fullRoot + Path.DirectorySeparatorChar;
            if (!fullPath.StartsWith(rootPrefix, StringComparison.OrdinalIgnoreCase))
            {
                throw new ArgumentException(label + " path must be inside the working directory");
            }

            string parent = Path.GetDirectoryName(fullPath);
            if (string.IsNullOrEmpty(parent) || !Directory.Exists(parent))
            {
                throw new ArgumentException(label + " parent directory does not exist: " + parent);
            }

            List<SafeFileHandle> guardHandles = new List<SafeFileHandle>();
            try
            {
                SafeFileHandle rootHandle = null;
                SafeFileHandle parentHandle = null;
                Stack<string> components = DirectoryComponents(parent);
                while (components.Count != 0)
                {
                    string component = components.Pop();
                    SafeFileHandle componentHandle = OpenPinnedDirectory(
                        component,
                        label + " component " + component);
                    guardHandles.Add(componentHandle);
                    if (string.Equals(
                        component.TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar),
                        fullRoot.TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar),
                        StringComparison.OrdinalIgnoreCase))
                    {
                        rootHandle = componentHandle;
                    }

                    if (string.Equals(
                        component.TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar),
                        parent.TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar),
                        StringComparison.OrdinalIgnoreCase))
                    {
                        parentHandle = componentHandle;
                    }
                }

                if (rootHandle == null || parentHandle == null)
                {
                    throw new IOException(label + " could not pin the working-directory chain");
                }

                string rootCanonical = CanonicalPath(rootHandle, label + " working directory");
                string parentCanonical = CanonicalPath(parentHandle, label + " parent");
                RequireCanonicalContained(parentCanonical, rootCanonical, label);
                return new DirectoryPin(
                    parent,
                    guardHandles,
                    Identity(parentHandle, label + " parent"),
                    parentCanonical,
                    rootCanonical,
                    label);
            }
            catch
            {
                DisposeHandles(guardHandles);
                throw;
            }
        }

        private static void ValidateDirectoryChain(string directory, string label)
        {
            Stack<string> components = DirectoryComponents(directory);
            while (components.Count != 0)
            {
                string component = components.Pop();
                using (SafeFileHandle handle = OpenDirectory(component, label))
                {
                    ByHandleFileInformation information = GetInformation(handle, label);
                    RejectReparse(information, label + " component " + component);
                    if ((information.FileAttributes & Native.FileAttributeDirectory) == 0)
                    {
                        throw new IOException(label + " component is not a directory: " + component);
                    }
                }
            }
        }

        private static Stack<string> DirectoryComponents(string directory)
        {
            Stack<string> components = new Stack<string>();
            DirectoryInfo current = new DirectoryInfo(Path.GetFullPath(directory));
            while (current != null)
            {
                components.Push(current.FullName);
                current = current.Parent;
            }

            return components;
        }

        private static void DisposeHandles(List<SafeFileHandle> handles)
        {
            for (int index = handles.Count - 1; index >= 0; index--)
            {
                handles[index].Dispose();
            }

            handles.Clear();
        }

        private static SafeFileHandle OpenDirectory(string path, string label)
        {
            return OpenDirectory(path, label, true);
        }

        private static SafeFileHandle OpenPinnedDirectory(string path, string label)
        {
            return OpenDirectory(path, label, false);
        }

        private static SafeFileHandle OpenDirectory(string path, string label, bool shareDelete)
        {
            uint shareMode = Native.FileShareRead | Native.FileShareWrite;
            uint desiredAccess = 0;
            if (shareDelete)
            {
                shareMode |= Native.FileShareDelete;
            }
            else
            {
                // Attribute-only opens do not participate in Windows share-access
                // accounting. FILE_LIST_DIRECTORY is enough to make the missing
                // FILE_SHARE_DELETE bit protect this component from rename/delete.
                desiredAccess = Native.FileListDirectory;
            }

            SafeFileHandle handle = Native.CreateFile(
                path,
                desiredAccess,
                shareMode,
                IntPtr.Zero,
                Native.OpenExisting,
                Native.FileFlagBackupSemantics | Native.FileFlagOpenReparsePoint,
                IntPtr.Zero);
            if (handle.IsInvalid)
            {
                int error = Marshal.GetLastWin32Error();
                handle.Dispose();
                throw new Win32Exception(error, "CreateFileW(" + label + ") failed");
            }

            try
            {
                ByHandleFileInformation information = GetInformation(handle, label);
                RejectReparse(information, label + " directory");
                if ((information.FileAttributes & Native.FileAttributeDirectory) == 0)
                {
                    throw new IOException(label + " is not a directory");
                }
            }
            catch
            {
                handle.Dispose();
                throw;
            }

            return handle;
        }

        private static SafeFileHandle OpenExistingNode(string path, bool allowMissing)
        {
            SafeFileHandle handle = Native.CreateFile(
                path,
                0,
                Native.FileShareRead | Native.FileShareWrite | Native.FileShareDelete,
                IntPtr.Zero,
                Native.OpenExisting,
                Native.FileFlagOpenReparsePoint,
                IntPtr.Zero);
            if (!handle.IsInvalid)
            {
                return handle;
            }

            int error = Marshal.GetLastWin32Error();
            handle.Dispose();
            if (allowMissing && (error == Native.ErrorFileNotFound || error == Native.ErrorPathNotFound))
            {
                return null;
            }

            throw new Win32Exception(error, "CreateFileW(path target) failed");
        }

        private static void EnsureTargetMissing(string path, string label)
        {
            using (SafeFileHandle existing = OpenExistingNode(path, true))
            {
                if (existing != null)
                {
                    ByHandleFileInformation information = GetInformation(existing, label + " target");
                    RejectReparse(information, label + " target");
                    throw new IOException("refusing to overwrite " + label + " target");
                }
            }
        }

        private static ByHandleFileInformation GetInformation(SafeFileHandle handle, string label)
        {
            ByHandleFileInformation information;
            CheckBool(Native.GetFileInformationByHandle(handle, out information), "GetFileInformationByHandle(" + label + ")");
            return information;
        }

        private static FileIdentity Identity(SafeFileHandle handle, string label)
        {
            ByHandleFileInformation information = GetInformation(handle, label);
            return new FileIdentity(information.VolumeSerialNumber, information.FileIndexHigh, information.FileIndexLow);
        }

        private static void RejectReparse(ByHandleFileInformation information, string label)
        {
            if ((information.FileAttributes & Native.FileAttributeReparsePoint) != 0)
            {
                throw new IOException(label + " contains or is a reparse point");
            }
        }

        private static string CanonicalPath(SafeFileHandle handle, string label)
        {
            StringBuilder buffer = new StringBuilder(512);
            uint length = Native.GetFinalPathNameByHandle(handle, buffer, (uint)buffer.Capacity, 0);
            if (length == 0)
            {
                throw new Win32Exception(Marshal.GetLastWin32Error(), "GetFinalPathNameByHandleW(" + label + ") failed");
            }

            if (length >= buffer.Capacity)
            {
                buffer = new StringBuilder(checked((int)length + 1));
                length = Native.GetFinalPathNameByHandle(handle, buffer, (uint)buffer.Capacity, 0);
                if (length == 0 || length >= buffer.Capacity)
                {
                    throw new Win32Exception(Marshal.GetLastWin32Error(), "GetFinalPathNameByHandleW(" + label + ") failed");
                }
            }

            string value = buffer.ToString();
            if (value.StartsWith("\\\\?\\UNC\\", StringComparison.OrdinalIgnoreCase))
            {
                value = "\\\\" + value.Substring(8);
            }
            else if (value.StartsWith("\\\\?\\", StringComparison.OrdinalIgnoreCase))
            {
                value = value.Substring(4);
            }

            return Path.GetFullPath(value).TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
        }

        private static void RequireCanonicalContained(string path, string root, string label)
        {
            string rootPrefix = root.TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar) + Path.DirectorySeparatorChar;
            if (!string.Equals(path, root, StringComparison.OrdinalIgnoreCase) &&
                !path.StartsWith(rootPrefix, StringComparison.OrdinalIgnoreCase))
            {
                throw new IOException(label + " canonical path escapes the working directory");
            }
        }

        private sealed class DirectoryPin : IDisposable
        {
            internal readonly string ParentPath;
            internal readonly string RootCanonical;
            private readonly List<SafeFileHandle> guardHandles;
            private readonly FileIdentity identity;
            private readonly string canonical;
            private readonly string label;

            internal DirectoryPin(
                string parentPath,
                List<SafeFileHandle> guardHandles,
                FileIdentity identity,
                string canonical,
                string rootCanonical,
                string label)
            {
                ParentPath = parentPath;
                this.guardHandles = guardHandles;
                this.identity = identity;
                this.canonical = canonical;
                RootCanonical = rootCanonical;
                this.label = label;
            }

            internal void Verify()
            {
                ValidateDirectoryChain(ParentPath, label + " parent recheck");
                using (SafeFileHandle current = OpenDirectory(ParentPath, label + " parent recheck"))
                {
                    if (!identity.Equals(Identity(current, label + " parent recheck")) ||
                        !string.Equals(canonical, CanonicalPath(current, label + " parent recheck"), StringComparison.OrdinalIgnoreCase))
                    {
                        throw new IOException(label + " parent directory identity changed");
                    }
                }
            }

            internal bool StillMatches()
            {
                try
                {
                    Verify();
                    return true;
                }
                catch
                {
                    return false;
                }
            }

            public void Dispose()
            {
                DisposeHandles(guardHandles);
            }
        }

        private struct FileIdentity : IEquatable<FileIdentity>
        {
            private readonly uint volume;
            private readonly uint high;
            private readonly uint low;

            internal FileIdentity(uint volume, uint high, uint low)
            {
                this.volume = volume;
                this.high = high;
                this.low = low;
            }

            public bool Equals(FileIdentity other)
            {
                return volume == other.volume && high == other.high && low == other.low;
            }
        }
    }

    private static void ValidateEnvironmentName(string name)
    {
        if (string.IsNullOrEmpty(name) || name.IndexOf('=') >= 0 || name.IndexOf('\0') >= 0)
        {
            throw new ArgumentException("environment names must not be empty or contain '=' or NUL");
        }

        for (int index = 0; index < name.Length; index++)
        {
            char current = name[index];
            bool valid = current == '_' || current >= 'A' && current <= 'Z' || current >= 'a' && current <= 'z' || index > 0 && current >= '0' && current <= '9';
            if (!valid)
            {
                throw new ArgumentException("invalid environment name: " + name);
            }
        }
    }

    private static IntPtr BuildEnvironmentBlock(Options options)
    {
        SortedDictionary<string, string> variables = new SortedDictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        if (options.EnvironmentMode == "inherit")
        {
            foreach (DictionaryEntry entry in Environment.GetEnvironmentVariables())
            {
                variables[(string)entry.Key] = (string)entry.Value;
            }
        }

        foreach (KeyValuePair<string, string> entry in options.EnvironmentOverrides)
        {
            variables[entry.Key] = entry.Value;
        }

        StringBuilder block = new StringBuilder();
        foreach (KeyValuePair<string, string> entry in variables)
        {
            block.Append(entry.Key);
            block.Append('=');
            block.Append(entry.Value);
            block.Append('\0');
        }

        block.Append('\0');
        if (variables.Count == 0)
        {
            block.Append('\0');
        }

        byte[] bytes = Encoding.Unicode.GetBytes(block.ToString());
        IntPtr native = Marshal.AllocHGlobal(bytes.Length);
        Marshal.Copy(bytes, 0, native, bytes.Length);
        return native;
    }

    private static string BuildCommandLine(string executable, IList<string> arguments)
    {
        StringBuilder command = new StringBuilder(QuoteWindowsArgument(executable));
        for (int index = 0; index < arguments.Count; index++)
        {
            command.Append(' ');
            command.Append(QuoteWindowsArgument(arguments[index]));
        }

        if (command.Length >= 32767)
        {
            throw new ArgumentException("child command line including its terminating NUL exceeds 32767 UTF-16 code units");
        }

        return command.ToString();
    }

    private static string QuoteWindowsArgument(string argument)
    {
        if (argument.Length != 0 && argument.IndexOfAny(new[] { ' ', '\t', '\n', '\v', '"' }) < 0)
        {
            return argument;
        }

        StringBuilder quoted = new StringBuilder();
        quoted.Append('"');
        int backslashes = 0;
        for (int index = 0; index < argument.Length; index++)
        {
            char current = argument[index];
            if (current == '\\')
            {
                backslashes++;
            }
            else if (current == '"')
            {
                quoted.Append('\\', backslashes * 2 + 1);
                quoted.Append('"');
                backslashes = 0;
            }
            else
            {
                quoted.Append('\\', backslashes);
                quoted.Append(current);
                backslashes = 0;
            }
        }

        quoted.Append('\\', backslashes * 2);
        quoted.Append('"');
        return quoted.ToString();
    }

    private static string StepName(StepKind kind)
    {
        switch (kind)
        {
            case StepKind.WaitOutputUtf8: return "wait_output_utf8";
            case StepKind.WaitPath: return "wait_path";
            case StepKind.WriteUtf8: return "write_utf8";
            case StepKind.WriteBase64: return "write_base64";
            case StepKind.Resize: return "resize";
            case StepKind.CreateReleaseFile: return "create_release_file";
            case StepKind.AssertAlive: return "assert_alive";
            case StepKind.WaitExit: return "wait_exit";
            default: throw new ArgumentOutOfRangeException("kind");
        }
    }

    private static string Hex(byte[] bytes)
    {
        return BitConverter.ToString(bytes).Replace("-", string.Empty).ToLowerInvariant();
    }

    private static void CheckBool(bool success, string operation)
    {
        if (!success)
        {
            throw new Win32Exception(Marshal.GetLastWin32Error(), operation + " failed");
        }
    }

    private static void CheckHResult(int result, string operation)
    {
        if (result < 0)
        {
            throw new COMException(operation + " failed", result);
        }
    }

    private static void CloseNative(ref IntPtr handle)
    {
        if (handle != IntPtr.Zero && handle != new IntPtr(-1))
        {
            IntPtr closing = handle;
            handle = IntPtr.Zero;
            CheckBool(Native.CloseHandle(closing), "CloseHandle");
        }
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct Coord
    {
        internal short X;
        internal short Y;

        internal Coord(short x, short y)
        {
            X = x;
            Y = y;
        }
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct SecurityAttributes
    {
        internal int Length;
        internal IntPtr SecurityDescriptor;
        internal int InheritHandle;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct StartupInfo
    {
        internal uint Size;
        internal IntPtr Reserved;
        internal IntPtr Desktop;
        internal IntPtr Title;
        internal uint X;
        internal uint Y;
        internal uint XSize;
        internal uint YSize;
        internal uint XCountChars;
        internal uint YCountChars;
        internal uint FillAttribute;
        internal uint Flags;
        internal ushort ShowWindow;
        internal ushort ReservedSize;
        internal IntPtr ReservedPointer;
        internal IntPtr StandardInput;
        internal IntPtr StandardOutput;
        internal IntPtr StandardError;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct StartupInfoEx
    {
        internal StartupInfo StartupInfo;
        internal IntPtr AttributeList;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct ProcessInformation
    {
        internal IntPtr Process;
        internal IntPtr Thread;
        internal uint ProcessId;
        internal uint ThreadId;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct NativeFileTime
    {
        internal uint LowDateTime;
        internal uint HighDateTime;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct ByHandleFileInformation
    {
        internal uint FileAttributes;
        internal NativeFileTime CreationTime;
        internal NativeFileTime LastAccessTime;
        internal NativeFileTime LastWriteTime;
        internal uint VolumeSerialNumber;
        internal uint FileSizeHigh;
        internal uint FileSizeLow;
        internal uint NumberOfLinks;
        internal uint FileIndexHigh;
        internal uint FileIndexLow;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct JobObjectBasicLimitInformation
    {
        internal long PerProcessUserTimeLimit;
        internal long PerJobUserTimeLimit;
        internal uint LimitFlags;
        internal UIntPtr MinimumWorkingSetSize;
        internal UIntPtr MaximumWorkingSetSize;
        internal uint ActiveProcessLimit;
        internal UIntPtr Affinity;
        internal uint PriorityClass;
        internal uint SchedulingClass;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct IoCounters
    {
        internal ulong ReadOperationCount;
        internal ulong WriteOperationCount;
        internal ulong OtherOperationCount;
        internal ulong ReadTransferCount;
        internal ulong WriteTransferCount;
        internal ulong OtherTransferCount;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct JobObjectExtendedLimitInformation
    {
        internal JobObjectBasicLimitInformation BasicLimitInformation;
        internal IoCounters IoInfo;
        internal UIntPtr ProcessMemoryLimit;
        internal UIntPtr JobMemoryLimit;
        internal UIntPtr PeakProcessMemoryUsed;
        internal UIntPtr PeakJobMemoryUsed;
    }

    private static class Native
    {
        internal const int ErrorInsufficientBuffer = 122;
        internal const int ErrorFileNotFound = 2;
        internal const int ErrorPathNotFound = 3;
        internal const int ErrorInvalidHandle = 6;
        internal const int ErrorOperationAborted = 995;
        internal const int ErrorNotFound = 1168;
        internal const int ErrorBrokenPipe = 109;
        internal const int ErrorNoData = 232;
        internal const ulong ProcThreadAttributePseudoConsole = 0x00020016;
        internal const uint ExtendedStartupInfoPresent = 0x00080000;
        internal const uint CreateUnicodeEnvironment = 0x00000400;
        internal const uint WaitObject0 = 0;
        internal const uint WaitTimeout = 258;
        internal const uint WaitFailed = 0xffffffff;
        internal const uint FileShareRead = 0x00000001;
        internal const uint FileShareWrite = 0x00000002;
        internal const uint FileShareDelete = 0x00000004;
        internal const uint FileListDirectory = 0x00000001;
        internal const uint OpenExisting = 3;
        internal const uint FileAttributeDirectory = 0x00000010;
        internal const uint FileAttributeReparsePoint = 0x00000400;
        internal const uint FileFlagOpenReparsePoint = 0x00200000;
        internal const uint FileFlagBackupSemantics = 0x02000000;
        internal const int StdInputHandle = -10;
        internal const int StdOutputHandle = -11;
        internal const int StdErrorHandle = -12;
        internal const uint AttachParentProcess = 0xffffffff;
        internal const uint DuplicateSameAccess = 0x00000002;
        internal const uint CreateSuspended = 0x00000004;
        internal const uint JobObjectLimitKillOnJobClose = 0x00002000;
        internal const int JobObjectExtendedLimitInformationClass = 9;

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true, EntryPoint = "CreateJobObjectW")]
        internal static extern IntPtr CreateJobObject(IntPtr jobAttributes, string name);

        [DllImport("kernel32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        internal static extern bool SetInformationJobObject(
            IntPtr job,
            int informationClass,
            ref JobObjectExtendedLimitInformation information,
            uint informationLength);

        [DllImport("kernel32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        internal static extern bool AssignProcessToJobObject(IntPtr job, IntPtr process);

        [DllImport("kernel32.dll", SetLastError = true)]
        internal static extern uint ResumeThread(IntPtr thread);

        [DllImport("kernel32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        internal static extern bool TerminateJobObject(IntPtr job, int exitCode);

        [DllImport("kernel32.dll")]
        internal static extern IntPtr GetCurrentProcess();

        [DllImport("kernel32.dll")]
        internal static extern IntPtr GetCurrentThread();

        [DllImport("kernel32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        internal static extern bool DuplicateHandle(
            IntPtr sourceProcess,
            IntPtr sourceHandle,
            IntPtr targetProcess,
            out IntPtr targetHandle,
            uint desiredAccess,
            [MarshalAs(UnmanagedType.Bool)] bool inheritHandle,
            uint options);

        [DllImport("kernel32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        internal static extern bool CancelSynchronousIo(IntPtr thread);

        [DllImport("kernel32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        internal static extern bool WriteFile(
            IntPtr file,
            byte[] buffer,
            uint bytesToWrite,
            out uint bytesWritten,
            IntPtr overlapped);

        [DllImport("kernel32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        internal static extern bool ReadFile(
            IntPtr file,
            byte[] buffer,
            uint bytesToRead,
            out uint bytesRead,
            IntPtr overlapped);

        [DllImport("kernel32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        internal static extern bool PeekNamedPipe(
            IntPtr pipe,
            IntPtr buffer,
            uint bufferSize,
            IntPtr bytesRead,
            out uint totalBytesAvailable,
            IntPtr bytesLeftThisMessage);

        [DllImport("kernel32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        internal static extern bool FreeConsole();

        [DllImport("kernel32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        internal static extern bool AttachConsole(uint processId);

        [DllImport("kernel32.dll", SetLastError = true)]
        internal static extern IntPtr GetStdHandle(int standardHandle);

        [DllImport("kernel32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        internal static extern bool SetStdHandle(int standardHandle, IntPtr handle);

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true, EntryPoint = "CreateFileW")]
        internal static extern SafeFileHandle CreateFile(
            string fileName,
            uint desiredAccess,
            uint shareMode,
            IntPtr securityAttributes,
            uint creationDisposition,
            uint flagsAndAttributes,
            IntPtr templateFile);

        [DllImport("kernel32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        internal static extern bool GetFileInformationByHandle(
            SafeFileHandle file,
            out ByHandleFileInformation information);

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true, EntryPoint = "GetFinalPathNameByHandleW")]
        internal static extern uint GetFinalPathNameByHandle(
            SafeFileHandle file,
            StringBuilder path,
            uint pathLength,
            uint flags);

        [DllImport("kernel32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        internal static extern bool CreatePipe(out IntPtr readPipe, out IntPtr writePipe, ref SecurityAttributes attributes, uint size);

        [DllImport("kernel32.dll", SetLastError = true)]
        internal static extern int CreatePseudoConsole(Coord size, IntPtr input, IntPtr output, uint flags, out IntPtr pseudoConsole);

        [DllImport("kernel32.dll", SetLastError = true)]
        internal static extern int ResizePseudoConsole(IntPtr pseudoConsole, Coord size);

        [DllImport("kernel32.dll")]
        internal static extern void ClosePseudoConsole(IntPtr pseudoConsole);

        [DllImport("kernel32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        internal static extern bool InitializeProcThreadAttributeList(IntPtr attributeList, int attributeCount, uint flags, ref UIntPtr size);

        [DllImport("kernel32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        internal static extern bool UpdateProcThreadAttribute(
            IntPtr attributeList,
            uint flags,
            UIntPtr attribute,
            IntPtr value,
            UIntPtr size,
            IntPtr previousValue,
            IntPtr returnSize);

        [DllImport("kernel32.dll")]
        internal static extern void DeleteProcThreadAttributeList(IntPtr attributeList);

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true, EntryPoint = "CreateProcessW")]
        [return: MarshalAs(UnmanagedType.Bool)]
        internal static extern bool CreateProcess(
            string applicationName,
            StringBuilder commandLine,
            IntPtr processAttributes,
            IntPtr threadAttributes,
            [MarshalAs(UnmanagedType.Bool)] bool inheritHandles,
            uint creationFlags,
            IntPtr environment,
            string currentDirectory,
            ref StartupInfoEx startupInfo,
            out ProcessInformation processInformation);

        [DllImport("kernel32.dll", SetLastError = true)]
        internal static extern uint WaitForSingleObject(IntPtr handle, uint milliseconds);

        [DllImport("kernel32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        internal static extern bool GetExitCodeProcess(IntPtr process, out uint exitCode);

        [DllImport("kernel32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        internal static extern bool TerminateProcess(IntPtr process, int exitCode);

        [DllImport("kernel32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        internal static extern bool CloseHandle(IntPtr handle);
    }
}
