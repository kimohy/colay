using System;
using System.Diagnostics;
using System.IO;
using System.Security.Cryptography;
using System.Text;
using System.Threading;

internal static class WindowsConptyScenarioTestChild
{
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
                // Keep the test child from invoking Windows Error Reporting while the harness is validating cleanup.
            }

            return 70;
        }
    }

    private static int Run(string[] args)
    {
        if (args.Length != 4)
        {
            Console.Error.WriteLine("expected barrier path, release path, input text, and release base64");
            return 64;
        }

        Console.OutputEncoding = new UTF8Encoding(false);
        if (!string.Equals(Environment.GetEnvironmentVariable("COLAY_CONPTY_SELF_TEST"), "환경", StringComparison.Ordinal))
        {
            Console.Error.WriteLine("environment override was not delivered");
            return 65;
        }

        string barrierPath = Path.GetFullPath(args[0]);
        string releasePath = Path.GetFullPath(args[1]);
        byte[] expectedRelease = Convert.FromBase64String(args[3]);

        Console.WriteLine("READY-한글");
        File.WriteAllText(barrierPath, "barrier-ready", new UTF8Encoding(false));

        string input = Console.ReadLine();
        if (!string.Equals(input, args[2], StringComparison.Ordinal))
        {
            Console.Error.WriteLine("unexpected input: " + input);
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
