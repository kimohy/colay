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

            if (!Path.IsPathRooted(options.Executable))
            {
                throw new ArgumentException("--executable must be an absolute path");
            }

            options.Executable = Path.GetFullPath(options.Executable);
            options.WorkingDirectory = Path.GetFullPath(options.WorkingDirectory);
            options.ScenarioPath = Path.GetFullPath(options.ScenarioPath);
            options.CapturePath = Path.GetFullPath(options.CapturePath);
            options.EvidencePath = Path.GetFullPath(options.EvidencePath);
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
                        RequireContainedPath(step.Path, options.WorkingDirectory, label);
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
        private FileStream input;
        private CaptureReader capture;

        internal ScenarioRunner(Options options, Evidence evidence)
        {
            this.options = options;
            this.evidence = evidence;
        }

        internal void Run()
        {
            try
            {
                StartChild();
                for (int index = 0; index < options.Steps.Count; index++)
                {
                    Execute(index, options.Steps[index]);
                }

                CloseInput();
                ClosePseudoConsole();
                if (!capture.WaitForCompletion(options.MaximumWatchdogMs))
                {
                    throw new TimeoutException("capture reader did not finish before watchdog expiry");
                }

                capture.ThrowIfFailed();
                evidence.CaptureBytes = capture.Length;
                evidence.CaptureSha256 = capture.Sha256Hex();
            }
            finally
            {
                Cleanup();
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
                startup.StartupInfo.Flags = Native.StartfUseStdHandles;
                startup.AttributeList = attributeList;
                environment = BuildEnvironmentBlock(options);
                StringBuilder commandLine = new StringBuilder(BuildCommandLine(options.Executable, options.Arguments));
                CheckBool(
                    Native.CreateProcess(
                        options.Executable,
                        commandLine,
                        IntPtr.Zero,
                        IntPtr.Zero,
                        false,
                        Native.ExtendedStartupInfoPresent | Native.CreateUnicodeEnvironment,
                        environment,
                        options.WorkingDirectory,
                        ref startup,
                        out processInformation),
                    "CreateProcessW");

                process = processInformation.Process;
                processInformation.Process = IntPtr.Zero;
                evidence.ProcessId = processInformation.ProcessId;
                CloseNative(ref processInformation.Thread);
                CloseNative(ref inputRead);
                CloseNative(ref outputWrite);

                SafeFileHandle inputHandle = new SafeFileHandle(inputWrite, true);
                inputWrite = IntPtr.Zero;
                try
                {
                    input = new FileStream(inputHandle, FileAccess.Write, 4096, false);
                    inputHandle = null;
                }
                finally
                {
                    if (inputHandle != null)
                    {
                        inputHandle.Dispose();
                    }
                }

                IntPtr captureHandle = outputRead;
                outputRead = IntPtr.Zero;
                capture = new CaptureReader(captureHandle, options.CapturePath);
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

        private void Execute(int index, ScenarioStep step)
        {
            EventRecord record = new EventRecord(index, StepName(step.Kind));
            evidence.Events.Add(record);
            try
            {
                switch (step.Kind)
                {
                    case StepKind.WaitOutputUtf8:
                        if (!capture.WaitForBytes(step.Bytes, step.WatchdogMs))
                        {
                            throw new TimeoutException("WAIT_OUTPUT_UTF8 watchdog expired");
                        }

                        break;
                    case StepKind.WaitPath:
                        WaitForPath(step.Path, step.WatchdogMs);
                        break;
                    case StepKind.WriteUtf8:
                    case StepKind.WriteBase64:
                        Write(step.Bytes);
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
                        string temporaryRelease = step.Path + ".tmp-" + Guid.NewGuid().ToString("N");
                        try
                        {
                            using (FileStream release = new FileStream(temporaryRelease, FileMode.CreateNew, FileAccess.Write, FileShare.None))
                            {
                                release.Write(step.Bytes, 0, step.Bytes.Length);
                                release.Flush(true);
                            }

                            if (File.Exists(step.Path) || Directory.Exists(step.Path))
                            {
                                throw new IOException("refusing to overwrite release path: " + step.Path);
                            }

                            File.Move(temporaryRelease, step.Path);
                        }
                        finally
                        {
                            if (File.Exists(temporaryRelease))
                            {
                                File.Delete(temporaryRelease);
                            }
                        }

                        record.ByteCount = step.Bytes.Length;
                        break;
                    case StepKind.AssertAlive:
                        if (Native.WaitForSingleObject(process, 0) != Native.WaitTimeout)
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
                record.FinishedAtUtc = Timestamp();
            }
        }

        private void Write(byte[] bytes)
        {
            if (input == null)
            {
                throw new InvalidOperationException("ConPTY input is closed");
            }

            input.Write(bytes, 0, bytes.Length);
            input.Flush();
        }

        private void WaitForPath(string path, int watchdogMs)
        {
            Stopwatch watchdog = Stopwatch.StartNew();
            while (!File.Exists(path))
            {
                if (watchdog.ElapsedMilliseconds >= watchdogMs)
                {
                    throw new TimeoutException("WAIT_PATH watchdog expired: " + path);
                }

                if (Native.WaitForSingleObject(process, 0) != Native.WaitTimeout)
                {
                    throw new InvalidOperationException("child exited before WAIT_PATH completed: " + path);
                }

                Thread.Sleep(10);
            }
        }

        private void Cleanup()
        {
            try
            {
                CloseInput();
            }
            finally
            {
                try
                {
                    if (process != IntPtr.Zero && Native.WaitForSingleObject(process, 0) == Native.WaitTimeout)
                    {
                        Native.TerminateProcess(process, ObserverFailureExitCode);
                        Native.WaitForSingleObject(process, 2000);
                    }
                }
                finally
                {
                    CloseNative(ref inputWrite);
                    CloseNative(ref outputRead);
                    try
                    {
                        ClosePseudoConsole();
                    }
                    finally
                    {
                        try
                        {
                            if (capture != null)
                            {
                                if (capture.WaitForCompletion(2000))
                                {
                                    evidence.CaptureBytes = capture.Length;
                                    evidence.CaptureSha256 = capture.Sha256Hex();
                                }

                                capture.Dispose();
                                capture = null;
                            }
                        }
                        finally
                        {
                            CloseNative(ref process);
                        }
                    }
                }
            }
        }

        private void CloseInput()
        {
            if (input != null)
            {
                input.Dispose();
                input = null;
            }
        }

        private void ClosePseudoConsole()
        {
            if (pseudoConsole != IntPtr.Zero)
            {
                Native.ClosePseudoConsole(pseudoConsole);
                pseudoConsole = IntPtr.Zero;
            }
        }
    }

    private sealed class CaptureReader : IDisposable
    {
        private readonly object gate = new object();
        private readonly FileStream input;
        private readonly FileStream capture;
        private readonly MemoryStream bytes = new MemoryStream();
        private readonly Thread thread;
        private Exception failure;
        private bool completed;
        private bool started;

        internal CaptureReader(IntPtr outputRead, string capturePath)
        {
            SafeFileHandle outputHandle = new SafeFileHandle(outputRead, true);
            FileStream openedInput = null;
            FileStream openedCapture = null;
            try
            {
                openedCapture = new FileStream(capturePath, FileMode.CreateNew, FileAccess.Write, FileShare.Read);
                openedInput = new FileStream(outputHandle, FileAccess.Read, 4096, false);
                outputHandle = null;
                Thread openedThread = new Thread(Pump);
                openedThread.IsBackground = true;
                openedThread.Name = "colay-conpty-capture";
                input = openedInput;
                capture = openedCapture;
                thread = openedThread;
                openedInput = null;
                openedCapture = null;
            }
            finally
            {
                if (openedInput != null)
                {
                    openedInput.Dispose();
                }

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

        internal bool WaitForBytes(byte[] token, int watchdogMs)
        {
            Stopwatch watchdog = Stopwatch.StartNew();
            lock (gate)
            {
                while (!Contains(bytes.GetBuffer(), checked((int)bytes.Length), token))
                {
                    if (failure != null)
                    {
                        throw new IOException("ConPTY capture failed", failure);
                    }

                    if (completed)
                    {
                        return false;
                    }

                    long remaining = watchdogMs - watchdog.ElapsedMilliseconds;
                    if (remaining <= 0)
                    {
                        return false;
                    }

                    Monitor.Wait(gate, (int)Math.Min(remaining, int.MaxValue));
                }

                return true;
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

        internal void ThrowIfFailed()
        {
            lock (gate)
            {
                if (failure != null)
                {
                    throw new IOException("ConPTY capture failed", failure);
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
            input.Dispose();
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
                    int count = input.Read(buffer, 0, buffer.Length);
                    if (count == 0)
                    {
                        break;
                    }

                    lock (gate)
                    {
                        capture.Write(buffer, 0, count);
                        capture.Flush();
                        bytes.Write(buffer, 0, count);
                        Monitor.PulseAll(gate);
                    }
                }
            }
            catch (Exception error)
            {
                lock (gate)
                {
                    failure = error;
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

        private static bool Contains(byte[] haystack, int haystackLength, byte[] needle)
        {
            if (needle.Length > haystackLength)
            {
                return false;
            }

            for (int start = 0; start <= haystackLength - needle.Length; start++)
            {
                int offset = 0;
                while (offset < needle.Length && haystack[start + offset] == needle[offset])
                {
                    offset++;
                }

                if (offset == needle.Length)
                {
                    return true;
                }
            }

            return false;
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

    private static void RequireContainedPath(string path, string root, string label)
    {
        string rootPrefix = Path.GetFullPath(root).TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar) + Path.DirectorySeparatorChar;
        if (!path.StartsWith(rootPrefix, StringComparison.OrdinalIgnoreCase))
        {
            throw new ArgumentException(label + " release path must be inside the working directory");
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
            Native.CloseHandle(handle);
            handle = IntPtr.Zero;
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

    private static class Native
    {
        internal const int ErrorInsufficientBuffer = 122;
        internal const ulong ProcThreadAttributePseudoConsole = 0x00020016;
        internal const uint ExtendedStartupInfoPresent = 0x00080000;
        internal const uint CreateUnicodeEnvironment = 0x00000400;
        internal const uint StartfUseStdHandles = 0x00000100;
        internal const uint WaitObject0 = 0;
        internal const uint WaitTimeout = 258;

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
