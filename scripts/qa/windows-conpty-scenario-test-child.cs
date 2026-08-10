using System;
using System.Diagnostics;
using System.IO;
using System.Security.Cryptography;
using System.Text;
using System.Threading;

internal static class WindowsConptyScenarioTestChild
{
    private const string RequiredEnvironmentName = "COLAY_CONPTY_SELF_TEST";
    private const string ForbiddenEnvironmentName = "COLAY_CONPTY_FORBIDDEN_SENTINEL";
    private const string SystemRootEnvironmentName = "SystemRoot";

    private static int Main(string[] args)
    {
        try
        {
            return Run(args);
        }
        catch (Exception error)
        {
            try
            {
                if (args.Length != 0)
                {
                    string directory = Path.GetDirectoryName(Path.GetFullPath(args[0]));
                    File.WriteAllText(
                        Path.Combine(directory, "child-error.txt"),
                        error.GetType().FullName + Environment.NewLine + error.Message,
                        new UTF8Encoding(false));
                }
            }
            catch
            {
                // Avoid Windows Error Reporting while the harness validates cleanup.
            }

            return 70;
        }
    }

    private static int Run(string[] args)
    {
        if (args.Length == 1 && string.Equals(args[0], "--grandchild", StringComparison.Ordinal))
        {
            string marker = Environment.GetEnvironmentVariable("COLAY_CONPTY_GRANDCHILD_MARKER");
            if (string.IsNullOrEmpty(marker))
            {
                return 71;
            }

            File.WriteAllText(marker, Process.GetCurrentProcess().Id.ToString(), new UTF8Encoding(false));
            Thread.Sleep(30000);
            return 0;
        }

        if (args.Length == 1 && string.Equals(args[0], "--delayed-output", StringComparison.Ordinal))
        {
            Thread.Sleep(250);
            Console.OutputEncoding = new UTF8Encoding(false);
            Console.WriteLine("DELAYED_FINAL_TOKEN");
            return 0;
        }

        if (args.Length != 5)
        {
            Console.Error.WriteLine("expected barrier path, release path, input text, release base64, and mode");
            return 64;
        }

        Console.InputEncoding = Encoding.Unicode;
        Console.OutputEncoding = new UTF8Encoding(false);
        if (!string.Equals(Environment.GetEnvironmentVariable(RequiredEnvironmentName), "\ud658\uacbd", StringComparison.Ordinal))
        {
            Console.Error.WriteLine("environment override was not delivered");
            return 65;
        }

        if (Environment.GetEnvironmentVariable(ForbiddenEnvironmentName) != null)
        {
            Console.Error.WriteLine("clear environment leaked a forbidden sentinel");
            return 69;
        }

        string systemRoot = Environment.GetEnvironmentVariable(SystemRootEnvironmentName);
        if (string.IsNullOrEmpty(systemRoot) || !Directory.Exists(systemRoot))
        {
            Console.Error.WriteLine("clear environment omitted a valid SystemRoot bootstrap path");
            return 73;
        }

        Console.WriteLine("CLEAR_ENV_OK");
        switch (args[4])
        {
            case "normal":
                return RunNormal(args);
            case "eof":
                Console.WriteLine("EOF_READY");
                return 0;
            case "nonreader":
                Console.WriteLine("NONREADER_READY");
                File.WriteAllText(Path.GetFullPath(args[0]), "barrier-ready", new UTF8Encoding(false));
                Thread.Sleep(30000);
                return 0;
            case "spam":
                Console.WriteLine("SPAM_READY");
                string output = new string('X', 4096);
                for (int index = 0; index < 64; index++)
                {
                    Console.Write(output);
                    Console.Out.Flush();
                }

                Thread.Sleep(30000);
                return 0;
            case "spawn-descendant":
                ProcessStartInfo descendantStart = new ProcessStartInfo();
                descendantStart.FileName = Process.GetCurrentProcess().MainModule.FileName;
                descendantStart.Arguments = "--grandchild";
                descendantStart.UseShellExecute = false;
                descendantStart.CreateNoWindow = true;
                descendantStart.EnvironmentVariables["COLAY_CONPTY_GRANDCHILD_MARKER"] = Path.GetFullPath(args[1]);
                using (Process descendant = Process.Start(descendantStart))
                {
                    Console.WriteLine("DESCENDANT_READY=" + descendant.Id.ToString());
                }

                Thread.Sleep(30000);
                return 0;
            case "delayed-descendant-output":
                ProcessStartInfo delayedStart = new ProcessStartInfo();
                delayedStart.FileName = Process.GetCurrentProcess().MainModule.FileName;
                delayedStart.Arguments = "--delayed-output";
                delayedStart.UseShellExecute = false;
                delayedStart.CreateNoWindow = false;
                using (Process delayed = Process.Start(delayedStart))
                {
                    // Job inheritance and the shared pseudoconsole keep the delayed writer contained.
                }

                return 0;
            case "stale-release":
                return RunStaleRelease(args);
            default:
                Console.Error.WriteLine("unknown mode");
                return 64;
        }
    }

    private static int RunStaleRelease(string[] args)
    {
        string barrierPath = Path.GetFullPath(args[0]);
        string releasePath = Path.GetFullPath(args[1]);

        Console.WriteLine("STALE_RELEASE_TOKEN");
        Console.Out.Flush();
        Thread.Sleep(250);
        File.WriteAllText(barrierPath, "stale-written", new UTF8Encoding(false));

        Stopwatch watchdog = Stopwatch.StartNew();
        while (!File.Exists(releasePath))
        {
            if (watchdog.ElapsedMilliseconds > 10000)
            {
                Console.Error.WriteLine("stale release file watchdog expired");
                return 72;
            }

            Thread.Sleep(10);
        }

        Console.WriteLine("STALE_RELEASE_TOKEN");
        return 0;
    }

    private static int RunNormal(string[] args)
    {
        string barrierPath = Path.GetFullPath(args[0]);
        string releasePath = Path.GetFullPath(args[1]);
        byte[] expectedRelease = Convert.FromBase64String(args[3]);

        Console.WriteLine("READY-\ud55c\uae00");
        Console.WriteLine("READY-\ud55c\uae00");
        File.WriteAllText(barrierPath, "barrier-ready", new UTF8Encoding(false));

        string input = Console.ReadLine();
        if (!string.Equals(input, args[2], StringComparison.Ordinal))
        {
            Console.Error.WriteLine("unexpected input");
            return 66;
        }

        Console.WriteLine("INPUT_OK=" + Sha256Hex(Encoding.UTF8.GetBytes(input)));

        Stopwatch watchdog = Stopwatch.StartNew();
        while (!File.Exists(releasePath))
        {
            if (watchdog.ElapsedMilliseconds > 10000)
            {
                Console.Error.WriteLine("release file watchdog expired");
                return 67;
            }

            Thread.Sleep(10);
        }

        byte[] actualRelease = File.ReadAllBytes(releasePath);
        if (!Equal(actualRelease, expectedRelease))
        {
            Console.Error.WriteLine("release file content mismatch");
            return 68;
        }

        Console.WriteLine("RELEASE_OK=" + Sha256Hex(actualRelease));
        return 0;
    }

    private static bool Equal(byte[] left, byte[] right)
    {
        if (left.Length != right.Length)
        {
            return false;
        }

        for (int index = 0; index < left.Length; index++)
        {
            if (left[index] != right[index])
            {
                return false;
            }
        }

        return true;
    }

    private static string Sha256Hex(byte[] bytes)
    {
        using (SHA256 hash = SHA256.Create())
        {
            return BitConverter.ToString(hash.ComputeHash(bytes)).Replace("-", string.Empty).ToLowerInvariant();
        }
    }
}
